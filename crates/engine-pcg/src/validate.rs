//! Graph validation and the deterministic topological order.
use crate::graph::{Diagnostic, Edge, Graph, MAX_EDGES, MAX_ID_LEN, MAX_NODES, Node};
use crate::registry::{NodeDefinition, ParamType, Registry};
use std::collections::{BTreeMap, BTreeSet};

/// Checks a graph and returns every problem found (empty when valid).
///
/// Checks: size limits, node id validity and uniqueness, unknown node kinds, unknown ports
/// and parameters, parameter types/ranges, edge type compatibility, one edge per input,
/// missing required inputs, and cycles.
pub fn validate(graph: &Graph, registry: &Registry) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if graph.nodes.len() > MAX_NODES {
        out.push(Diagnostic::new(
            "pcg.limit.nodes",
            format!(
                "{} nodes exceed the limit of {MAX_NODES}",
                graph.nodes.len()
            ),
        ));
    }
    if graph.edges.len() > MAX_EDGES {
        out.push(Diagnostic::new(
            "pcg.limit.edges",
            format!(
                "{} edges exceed the limit of {MAX_EDGES}",
                graph.edges.len()
            ),
        ));
    }
    if graph.nodes.len() > MAX_NODES * 4 || graph.edges.len() > MAX_EDGES * 4 {
        return out; // refuse to analyse absurdly large graphs
    }
    let mut nodes = BTreeMap::new();
    for node in &graph.nodes {
        check_node(node, &mut nodes, registry, &mut out);
    }
    let mut connected: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    let mut seen_edges = BTreeSet::new();
    for edge in &graph.edges {
        if !seen_edges.insert(edge) {
            out.push(Diagnostic::new(
                "pcg.edge.duplicate",
                format!(
                    "edge {}.{} -> {}.{} is listed twice",
                    edge.from.node, edge.from.port, edge.to.node, edge.to.port
                ),
            ));
            continue;
        }
        if check_edge(edge, &nodes, registry, &mut out) {
            count_input(edge, &mut connected, &mut out);
        }
    }
    check_required_inputs(graph, registry, &connected, &mut out);
    if let Err(cycle) = topological_order(graph) {
        out.push(Diagnostic::new(
            "pcg.graph.cycle",
            format!("graph contains a cycle through: {}", cycle.join(", ")),
        ));
    }
    out
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Checks one node's id, kind and parameters, and records it in `nodes` by id.
fn check_node<'g>(
    node: &'g Node,
    nodes: &mut BTreeMap<&'g str, &'g Node>,
    registry: &Registry,
    out: &mut Vec<Diagnostic>,
) {
    if !valid_id(&node.id) {
        out.push(
            Diagnostic::new(
                "pcg.node.invalid_id",
                format!(
                    "node id `{}` must be 1..={MAX_ID_LEN} characters of [A-Za-z0-9_.-]",
                    node.id
                ),
            )
            .at_node(&node.id),
        );
    }
    if nodes.insert(node.id.as_str(), node).is_some() {
        out.push(
            Diagnostic::new("pcg.node.duplicate_id", "node id is used more than once")
                .at_node(&node.id),
        );
    }
    let Some(definition) = registry.definition(&node.kind) else {
        out.push(
            Diagnostic::new(
                "pcg.node.unknown_kind",
                format!("unknown node kind `{}`", node.kind),
            )
            .at_node(&node.id),
        );
        return;
    };
    check_params(node, definition, out);
}

fn check_params(node: &Node, definition: &NodeDefinition, out: &mut Vec<Diagnostic>) {
    for (name, value) in &node.params {
        match definition.param(name) {
            None => out.push(
                Diagnostic::new(
                    "pcg.param.unknown",
                    format!("`{}` has no parameter `{name}`", node.kind),
                )
                .at_node(&node.id),
            ),
            Some(spec) => {
                if let Err(reason) = spec.check(value) {
                    out.push(
                        Diagnostic::new(
                            "pcg.param.invalid",
                            format!("parameter `{name}`: {reason}"),
                        )
                        .at_node(&node.id),
                    );
                }
            }
        }
    }
    // Parameters whose default is not usable must be set explicitly.
    for spec in &definition.params {
        if matches!(spec.ty, ParamType::Entries) && !node.params.contains_key(&spec.name) {
            out.push(
                Diagnostic::new(
                    "pcg.param.required",
                    format!("parameter `{}` must be set", spec.name),
                )
                .at_node(&node.id),
            );
        }
    }
}

/// Checks that both ends of `edge` exist and have compatible ports. Returns `true` when
/// both ports exist, so the edge counts towards its input.
fn check_edge(
    edge: &Edge,
    nodes: &BTreeMap<&str, &Node>,
    registry: &Registry,
    out: &mut Vec<Diagnostic>,
) -> bool {
    let (from, to) = (
        nodes.get(edge.from.node.as_str()),
        nodes.get(edge.to.node.as_str()),
    );
    if from.is_none() {
        out.push(
            Diagnostic::new("pcg.edge.unknown_node", "edge source node does not exist")
                .at_node(&edge.from.node)
                .at_port(&edge.from.port),
        );
    }
    if to.is_none() {
        out.push(
            Diagnostic::new("pcg.edge.unknown_node", "edge target node does not exist")
                .at_node(&edge.to.node)
                .at_port(&edge.to.port),
        );
    }
    let (Some(from), Some(to)) = (from, to) else {
        return false;
    };
    let (Some(from_def), Some(to_def)) = (
        registry.definition(&from.kind),
        registry.definition(&to.kind),
    ) else {
        return false; // unknown kinds are already reported
    };
    let source = from_def.output(&edge.from.port);
    let target = to_def.input(&edge.to.port);
    if source.is_none() {
        out.push(
            Diagnostic::new(
                "pcg.edge.unknown_port",
                format!("`{}` has no output port `{}`", from.kind, edge.from.port),
            )
            .at_node(&edge.from.node)
            .at_port(&edge.from.port),
        );
    }
    if target.is_none() {
        out.push(
            Diagnostic::new(
                "pcg.edge.unknown_port",
                format!("`{}` has no input port `{}`", to.kind, edge.to.port),
            )
            .at_node(&edge.to.node)
            .at_port(&edge.to.port),
        );
    }
    let (Some(source), Some(target)) = (source, target) else {
        return false;
    };
    if source.ty != target.ty {
        out.push(
            Diagnostic::new(
                "pcg.edge.type_mismatch",
                format!(
                    "cannot connect {:?} output {}.{} to {:?} input",
                    source.ty, edge.from.node, edge.from.port, target.ty
                ),
            )
            .at_node(&edge.to.node)
            .at_port(&edge.to.port),
        );
    }
    true
}

/// Counts `edge` towards its input and reports the second edge into one input.
fn count_input<'g>(
    edge: &'g Edge,
    connected: &mut BTreeMap<(&'g str, &'g str), usize>,
    out: &mut Vec<Diagnostic>,
) {
    let count = connected
        .entry((edge.to.node.as_str(), edge.to.port.as_str()))
        .or_default();
    *count += 1;
    if *count == 2 {
        out.push(
            Diagnostic::new("pcg.input.multiple", "an input accepts only one edge")
                .at_node(&edge.to.node)
                .at_port(&edge.to.port),
        );
    }
}

fn check_required_inputs(
    graph: &Graph,
    registry: &Registry,
    connected: &BTreeMap<(&str, &str), usize>,
    out: &mut Vec<Diagnostic>,
) {
    for node in &graph.nodes {
        let Some(definition) = registry.definition(&node.kind) else {
            continue;
        };
        for input in definition.inputs.iter().filter(|i| i.required) {
            if !connected.contains_key(&(node.id.as_str(), input.name.as_str())) {
                out.push(
                    Diagnostic::new(
                        "pcg.input.missing",
                        format!("required input `{}` is not connected", input.name),
                    )
                    .at_node(&node.id)
                    .at_port(&input.name),
                );
            }
        }
    }
}

/// Deterministic topological order (ties broken by node id). `Err` lists the nodes that are
/// part of or downstream of a cycle.
pub(crate) fn topological_order(graph: &Graph) -> Result<Vec<&str>, Vec<String>> {
    let mut indegree: BTreeMap<&str, usize> =
        graph.nodes.iter().map(|n| (n.id.as_str(), 0)).collect();
    let mut outgoing: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in &graph.edges {
        if let (Some(_), Some(degree)) = (
            indegree.get(edge.from.node.as_str()),
            indegree.get(edge.to.node.as_str()).copied(),
        ) {
            indegree.insert(edge.to.node.as_str(), degree + 1);
            outgoing
                .entry(edge.from.node.as_str())
                .or_default()
                .push(edge.to.node.as_str());
        }
    }
    let mut ready: BTreeSet<&str> = indegree
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut order = Vec::with_capacity(indegree.len());
    while let Some(id) = ready.pop_first() {
        order.push(id);
        for next in outgoing.get(id).into_iter().flatten() {
            // Every edge target was indexed above, so the lookup always succeeds.
            if let Some(degree) = indegree.get_mut(next) {
                *degree -= 1;
                if *degree == 0 {
                    ready.insert(next);
                }
            }
        }
    }
    if order.len() == indegree.len() {
        Ok(order)
    } else {
        let done: BTreeSet<&str> = order.into_iter().collect();
        Err(indegree
            .keys()
            .filter(|id| !done.contains(*id))
            .map(|id| (*id).to_owned())
            .collect())
    }
}
