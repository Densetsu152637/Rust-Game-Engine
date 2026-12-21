//! The kind check: flow tree, function shapes, recursion and data availability.
use super::{Flow, FnShape, G, MAX_STATIC_LOOP, data_inputs, flow_outs, typed_ports};
use crate::{
    codes::graph as gc,
    graph::kind::{node, port, valid_event_name},
    value::{Value, ValueType},
};
use engine_graph::{PortDirection, valid_name};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn analyze(g: &mut G) -> Flow {
    let count = g.n.len();
    let mut flow = Flow {
        region: vec![None; count],
        parent: vec![None; count],
        members: BTreeMap::new(),
        fsigs: BTreeMap::new(),
        funcs: BTreeMap::new(),
    };
    check_node_params(g);

    // Flow tree: one parent per flow node, one edge per flow out port (except
    // `sequence.then`).
    for i in 0..count {
        for port_name in flow_outs(&g.n[i].ty) {
            let fanout = g.targets(i, port_name).len();
            if fanout > 1 && g.n[i].ty != node::SEQUENCE {
                let path = format!("/nodes/{}/ports/{port_name}", g.n[i].id);
                g.diag(
                    gc::FLOW_FANOUT,
                    path,
                    format!("the flow port {port_name:?} has {fanout} edges; use a sequence node"),
                );
            }
        }
        if g.is_flow(i) && g.inc[i].get(port::EXEC).is_some_and(|v| v.len() > 1) {
            let path = format!("/nodes/{}/ports/exec", g.n[i].id);
            g.diag(
                gc::FLOW_FANOUT,
                path,
                "a node has one flow parent; share code with a function instead of merging flows",
            );
        }
    }
    let mut entries: Vec<usize> = (0..count).filter(|i| g.is_entry(*i)).collect();
    entries.sort_by(|a, b| g.n[*a].id.cmp(&g.n[*b].id));
    for &entry in &entries {
        flow.region[entry] = Some(entry);
        let mut members = vec![entry];
        let mut stack = vec![entry];
        while let Some(u) = stack.pop() {
            let ty = g.n[u].ty.clone();
            for &port_name in flow_outs(&ty).iter().rev() {
                for &t in g.targets(u, port_name).iter().rev() {
                    if flow.region[t].is_some() || !g.is_flow(t) {
                        continue;
                    }
                    flow.region[t] = Some(entry);
                    flow.parent[t] = Some((u, port_name));
                    members.push(t);
                    stack.push(t);
                }
            }
        }
        flow.members.insert(entry, members);
    }
    for i in 0..count {
        if g.is_flow(i) && flow.region[i].is_none() {
            let path = g.node_path(i);
            g.diag(
                gc::UNREACHABLE,
                path,
                "no entry node reaches this flow node",
            );
        }
    }
    if !g.n.iter().any(|n| {
        matches!(
            n.ty.as_str(),
            node::ON_START | node::ON_UPDATE | node::ON_EVENT | node::ON_STOP
        )
    }) {
        g.diag(
            gc::ENTRY_MISSING,
            String::new(),
            "the graph has no on_start, on_update, on_event or on_stop entry",
        );
    }
    check_functions(g, &mut flow);
    check_recursion(g, &flow);
    check_reads(g, &flow);
    flow
}

fn check_node_params(g: &mut G) {
    for i in 0..g.n.len() {
        let id = g.n[i].id.clone();
        match g.n[i].ty.as_str() {
            node::ON_EVENT | node::EMIT_EVENT => {
                if !valid_event_name(g.n[i].str("event")) {
                    g.diag(
                        gc::EVENT_NAME,
                        format!("/nodes/{id}/params/event"),
                        "event names are lower-case dotted segments of [a-z0-9_], at most 128 bytes",
                    );
                }
            }
            node::CONST => {
                let ty = ValueType::parse(g.n[i].str("type")).unwrap_or(ValueType::Float);
                let value = g.n[i].params.get("value").cloned().unwrap_or_default();
                if Value::from_json(ty, &value).is_none() {
                    g.diag(
                        gc::CONST_TYPE,
                        format!("/nodes/{id}/params/value"),
                        format!("the value is not a finite, in-limit {}", ty.name()),
                    );
                }
            }
            node::FOR_RANGE => {
                let literal = !g.inc[i].contains_key("start") && !g.inc[i].contains_key("end");
                let span = g.n[i].int("end").saturating_sub(g.n[i].int("start"));
                if literal && span > MAX_STATIC_LOOP {
                    g.diag(
                        gc::LOOP_BOUND,
                        format!("/nodes/{id}"),
                        format!("a literal loop of {span} iterations exceeds {MAX_STATIC_LOOP}"),
                    );
                }
            }
            _ => {}
        }
    }
}

fn check_functions(g: &mut G, flow: &mut Flow) {
    check_function_shapes(g, flow);
    check_function_uses(g, flow);
}

/// Names each `function_entry` and records its parameters and results.
fn check_function_shapes(g: &mut G, flow: &mut Flow) {
    let mut entries: Vec<usize> = (0..g.n.len())
        .filter(|i| g.n[*i].ty == node::FUNCTION_ENTRY)
        .collect();
    entries.sort_by(|a, b| g.n[*a].id.cmp(&g.n[*b].id));
    for &f in &entries {
        let name = g.n[f].str("name").to_owned();
        let path = format!("/nodes/{}/params/name", g.n[f].id);
        if !valid_name(&name) {
            g.diag(
                gc::FUNCTION_UNKNOWN,
                path,
                "a function name is 1-64 characters of letters, digits, '_', '-' or '.'",
            );
            continue;
        }
        if flow.funcs.contains_key(&name) {
            g.diag(
                gc::FUNCTION_DUPLICATE,
                path,
                format!("function {name:?} is defined twice"),
            );
            continue;
        }
        flow.funcs.insert(name.clone(), f);
        // Parameters: extra data out ports of the entry.
        let mut shape = FnShape::default();
        match typed_ports(&g.n[f].extras, PortDirection::Out).filter(|_| {
            g.n[f]
                .extras
                .iter()
                .all(|p| p.direction == PortDirection::Out)
        }) {
            Some(params) => shape.params = params,
            None => g.diag(
                gc::FUNCTION_PORTS,
                format!("/nodes/{}", g.n[f].id),
                "function_entry extra ports must be typed data out ports",
            ),
        }
        // Results: the extra in ports shared by every return node of the function.
        let mut first: Option<Vec<(String, ValueType)>> = None;
        let members = flow.members.get(&f).cloned().unwrap_or_default();
        let returns: Vec<usize> = members
            .iter()
            .copied()
            .filter(|r| g.n[*r].ty == node::RETURN)
            .collect();
        for r in returns {
            let Some(results) = typed_ports(&g.n[r].extras, PortDirection::In).filter(|_| {
                g.n[r]
                    .extras
                    .iter()
                    .all(|p| p.direction == PortDirection::In)
            }) else {
                let path = g.node_path(r);
                g.diag(
                    gc::FUNCTION_PORTS,
                    path,
                    "return extra ports must be typed data in ports",
                );
                continue;
            };
            match &first {
                None => first = Some(results),
                Some(expected) if *expected != results => {
                    let path = g.node_path(r);
                    g.diag(
                        gc::FUNCTION_PORTS,
                        path,
                        "every return node of a function has the same extra ports",
                    );
                }
                Some(_) => {}
            }
        }
        shape.results = first.unwrap_or_default();
        flow.fsigs.insert(f, shape);
    }
}

/// Checks `return`, `wait` and `call_function` nodes against their functions.
fn check_function_uses(g: &mut G, flow: &Flow) {
    for i in 0..g.n.len() {
        match g.n[i].ty.as_str() {
            node::RETURN => {
                let in_function = flow.region[i].is_some_and(|e| g.n[e].ty == node::FUNCTION_ENTRY);
                if !in_function && !g.n[i].extras.is_empty() {
                    let path = g.node_path(i);
                    g.diag(
                        gc::FUNCTION_PORTS,
                        path,
                        "return outside a function takes no extra ports",
                    );
                }
            }
            node::WAIT => {
                if flow.region[i].is_some_and(|e| g.n[e].ty == node::FUNCTION_ENTRY) {
                    let path = g.node_path(i);
                    g.diag(
                        gc::LATENT_IN_FUNCTION,
                        path,
                        "wait is latent and may not appear inside a function",
                    );
                }
            }
            node::CALL_FUNCTION => {
                let name = g.n[i].str("function").to_owned();
                let path = format!("/nodes/{}", g.n[i].id);
                let Some(&f) = flow.funcs.get(&name) else {
                    g.diag(
                        gc::FUNCTION_UNKNOWN,
                        format!("{path}/params/function"),
                        format!("the document defines no function {name:?}"),
                    );
                    continue;
                };
                let shape = flow.fsigs.get(&f).cloned().unwrap_or_default();
                let side = |direction: PortDirection| -> Vec<(String, Option<ValueType>)> {
                    g.n[i]
                        .extras
                        .iter()
                        .filter(|p| p.direction == direction)
                        .map(|p| (p.name.clone(), ValueType::from_port_type(&p.ty)))
                        .collect()
                };
                let typed = |list: &[(String, ValueType)]| -> Vec<(String, Option<ValueType>)> {
                    list.iter().map(|(n, t)| (n.clone(), Some(*t))).collect()
                };
                let ok = side(PortDirection::In) == typed(&shape.params)
                    && side(PortDirection::Out) == typed(&shape.results);
                if !ok {
                    g.diag(
                        gc::FUNCTION_PORTS,
                        path,
                        format!(
                            "ports do not match function {name:?}: in ports are its parameters, out ports its results"
                        ),
                    );
                }
            }
            _ => {}
        }
    }
}

fn check_recursion(g: &mut G, flow: &Flow) {
    let mut callees: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..g.n.len() {
        if g.n[i].ty != node::CALL_FUNCTION {
            continue;
        }
        let (Some(region), Some(&target)) =
            (flow.region[i], flow.funcs.get(g.n[i].str("function")))
        else {
            continue;
        };
        if g.n[region].ty == node::FUNCTION_ENTRY {
            callees.entry(region).or_default().push(target);
        }
    }
    let mut color: BTreeMap<usize, u8> = BTreeMap::new();
    let mut reported = BTreeSet::new();
    for &start in flow.funcs.values() {
        if color.contains_key(&start) {
            continue;
        }
        color.insert(start, 1);
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        while let Some(&(node_idx, next)) = stack.last() {
            let children = callees.get(&node_idx).map_or(&[][..], Vec::as_slice);
            if let Some(&child) = children.get(next) {
                stack.last_mut().expect("non-empty").1 += 1;
                match color.get(&child) {
                    None => {
                        color.insert(child, 1);
                        stack.push((child, 0));
                    }
                    Some(1) => {
                        if reported.insert(child) {
                            let path = format!("/nodes/{}", g.n[child].id);
                            g.diag(
                                gc::FUNCTION_RECURSIVE,
                                path,
                                "functions may not call themselves, directly or indirectly",
                            );
                        }
                    }
                    Some(_) => {}
                }
            } else {
                color.insert(node_idx, 2);
                stack.pop();
            }
        }
    }
}

/// Whether `anc` is a strict flow ancestor of `node`; the port of `anc` leading
/// toward `node` when it is.
fn ancestor_via(flow: &Flow, anc: usize, node: usize) -> Option<&'static str> {
    let mut cursor = flow.parent[node];
    while let Some((p, via)) = cursor {
        if p == anc {
            return Some(via);
        }
        cursor = flow.parent[p];
    }
    None
}

fn check_reads(g: &mut G, flow: &Flow) {
    let mut problems = Vec::new();
    for (&entry, members) in &flow.members {
        for &reader in members.iter().filter(|m| !g.is_entry(**m)) {
            let mut stack: Vec<(usize, String, usize, String)> = data_inputs(g, reader)
                .into_iter()
                .map(|(port_name, p, pp)| (reader, port_name, p, pp))
                .collect();
            let mut seen = BTreeSet::new();
            while let Some((consumer, in_port, prod, prod_port)) = stack.pop() {
                let ok = if g.is_entry(prod) {
                    prod == entry
                } else if g.is_flow(prod) {
                    match ancestor_via(flow, prod, reader) {
                        Some(via) => {
                            !(g.n[prod].ty == node::FOR_RANGE
                                && prod_port == port::INDEX
                                && via != port::BODY)
                        }
                        None => false,
                    }
                } else {
                    if seen.insert(prod) {
                        for (port_name, p, pp) in data_inputs(g, prod) {
                            stack.push((prod, port_name, p, pp));
                        }
                    }
                    true
                };
                if !ok {
                    problems.push((consumer, in_port, prod, prod_port));
                }
            }
        }
    }
    problems.sort();
    problems.dedup();
    for (consumer, in_port, prod, prod_port) in problems {
        let path = format!("/nodes/{}/ports/{in_port}", g.n[consumer].id);
        let message = format!(
            "{}.{prod_port} is not available here: a flow output is readable only below its node \
             (a loop index only inside its body) and an entry output only in its own entry",
            g.n[prod].id
        );
        g.diag(gc::VALUE_UNAVAILABLE, path, message);
    }
}
