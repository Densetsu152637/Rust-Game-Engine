//! Analysis and code generation for `script_graph` documents.
//!
//! [`check_document`] is the kind check (no project, no signatures);
//! [`compile`] additionally resolves `call` nodes against a [`Signatures`] table and
//! returns a runnable [`Program`]. Neither executes anything.
use super::{
    kind::{node, port, shared_kind},
    program::{Program, VarDecl},
};
use crate::{
    host::Signatures,
    value::{Value, ValueType},
};
use analyze::analyze;
use codegen::Cg;
use engine_graph::{
    GraphDiagnostic, GraphDocument, Port, PortDirection, PortType, Strictness, validate,
};
use std::collections::BTreeMap;

mod analyze;
mod codegen;

/// Longest literal `for_range` the kind accepts (fuel bounds the rest at run time).
pub const MAX_STATIC_LOOP: i64 = 100_000;

/// The kind check: structure and data flow of the document, without a project.
pub fn check_document(doc: &GraphDocument) -> Vec<GraphDiagnostic> {
    match build(doc, None) {
        Ok(_) => Vec::new(),
        Err(diagnostics) => diagnostics,
    }
}

/// Validates and compiles `doc`, resolving host calls with `sigs`.
///
/// # Errors
/// Coded diagnostics: the generic graph rules, the kind rules (`script.graph.*`)
/// and, for host calls, `script.call.unknown` and `script.call.ports`.
pub fn compile(
    doc: &GraphDocument,
    sigs: &dyn Signatures,
) -> Result<Program, Vec<GraphDiagnostic>> {
    let generic = validate(doc, shared_kind(), Strictness::Complete);
    if !generic.is_empty() {
        return Err(generic);
    }
    build(doc, Some(sigs))
}

type R<T> = Result<T, ()>;

struct N {
    id: String,
    ty: String,
    ports: Vec<Port>,
    extras: Vec<Port>,
    params: BTreeMap<String, serde_json::Value>,
}

impl N {
    fn str(&self, key: &str) -> &str {
        self.params.get(key).and_then(|v| v.as_str()).unwrap_or("")
    }
    fn int(&self, key: &str) -> i64 {
        self.params.get(key).and_then(|v| v.as_i64()).unwrap_or(0)
    }
    fn float(&self, key: &str) -> f64 {
        self.params.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0)
    }
    fn bool(&self, key: &str) -> bool {
        self.params
            .get(key)
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
    fn port(&self, name: &str) -> Option<&Port> {
        self.ports.iter().find(|p| p.name == name)
    }
}

struct G {
    n: Vec<N>,
    /// Per node: in port -> producers `(node, out port)` in edge order.
    inc: Vec<BTreeMap<String, Vec<(usize, String)>>>,
    /// Per node: out port -> consumer nodes in edge order.
    out: Vec<BTreeMap<String, Vec<usize>>>,
    flow_call: Vec<bool>,
    vars: Vec<VarDecl>,
    diags: Vec<GraphDiagnostic>,
}

fn is_entry_type(ty: &str) -> bool {
    matches!(
        ty,
        node::ON_START | node::ON_UPDATE | node::ON_EVENT | node::ON_STOP | node::FUNCTION_ENTRY
    )
}

fn flow_outs(ty: &str) -> &'static [&'static str] {
    match ty {
        node::BRANCH => &[port::TRUE, port::FALSE],
        node::FOR_RANGE | node::WHILE => &[port::BODY, port::COMPLETED],
        node::GATE => &[port::THEN, port::CLOSED],
        node::RETURN => &[],
        _ => &[port::THEN],
    }
}

impl G {
    fn new(doc: &GraphDocument) -> Self {
        let kind = shared_kind();
        let mut index = BTreeMap::new();
        let mut n = Vec::new();
        for (i, node) in doc.nodes.iter().enumerate() {
            index.insert(node.id.as_str().to_owned(), i);
            let def = kind.registry.get(&node.node_type);
            let declared = def.map(|d| d.declared_ports()).unwrap_or_default();
            let ports = if node.ports.is_empty() {
                declared.clone()
            } else {
                node.ports.clone()
            };
            let extras = ports
                .iter()
                .filter(|p| !declared.iter().any(|d| d.name == p.name))
                .cloned()
                .collect();
            n.push(N {
                id: node.id.as_str().to_owned(),
                ty: node.node_type.clone(),
                ports,
                extras,
                params: def.map_or_else(|| node.params.clone(), |d| d.effective_params(node)),
            });
        }
        let mut inc = vec![BTreeMap::new(); n.len()];
        let mut out = vec![BTreeMap::new(); n.len()];
        for edge in &doc.edges {
            let (Some(&a), Some(&b)) = (
                index.get(edge.from.node.as_str()),
                index.get(edge.to.node.as_str()),
            ) else {
                continue;
            };
            inc[b]
                .entry(edge.to.port.clone())
                .or_insert_with(Vec::new)
                .push((a, edge.from.port.clone()));
            out[a]
                .entry(edge.from.port.clone())
                .or_insert_with(Vec::new)
                .push(b);
        }
        let flow_call = (0..n.len())
            .map(|i| {
                n[i].ty == node::CALL
                    && (inc[i].contains_key(port::EXEC) || out[i].contains_key(port::THEN))
            })
            .collect();
        let vars = doc
            .variables
            .iter()
            .filter_map(|v| {
                let ty = ValueType::from_port_type(&v.ty)?;
                let default = v
                    .default
                    .as_ref()
                    .and_then(|d| Value::from_json(ty, d))
                    .unwrap_or_else(|| ty.default_value());
                Some(VarDecl {
                    name: v.name.clone(),
                    ty,
                    default,
                })
            })
            .collect();
        Self {
            n,
            inc,
            out,
            flow_call,
            vars,
            diags: Vec::new(),
        }
    }

    fn is_entry(&self, i: usize) -> bool {
        is_entry_type(&self.n[i].ty)
    }
    fn is_flow(&self, i: usize) -> bool {
        match self.n[i].ty.as_str() {
            node::BRANCH
            | node::SEQUENCE
            | node::FOR_RANGE
            | node::WHILE
            | node::DO_ONCE
            | node::GATE
            | node::WAIT
            | node::RETURN
            | node::SET_VAR
            | node::CALL_FUNCTION
            | node::LOG
            | node::EMIT_EVENT => true,
            node::CALL => self.flow_call[i],
            _ => false,
        }
    }
    fn is_pure(&self, i: usize) -> bool {
        !self.is_entry(i) && !self.is_flow(i)
    }
    fn targets(&self, i: usize, port: &str) -> &[usize] {
        self.out[i].get(port).map_or(&[], Vec::as_slice)
    }
    fn producer(&self, i: usize, port: &str) -> Option<(usize, &str)> {
        self.inc[i]
            .get(port)
            .and_then(|v| v.first())
            .map(|(p, pp)| (*p, pp.as_str()))
    }
    fn diag(&mut self, code: &str, path: String, message: impl Into<String>) {
        self.diags.push(GraphDiagnostic::new(code, path, message));
    }
    fn node_path(&self, i: usize) -> String {
        format!("/nodes/{}", self.n[i].id)
    }
    fn var_type(&self, name: &str) -> Option<ValueType> {
        self.vars.iter().find(|v| v.name == name).map(|v| v.ty)
    }
}

/// Flow-tree facts shared by the checks and the code generator.
struct Flow {
    /// Entry node owning each flow node.
    region: Vec<Option<usize>>,
    parent: Vec<Option<(usize, &'static str)>>,
    /// Flow nodes of each entry region in visit order.
    members: BTreeMap<usize, Vec<usize>>,
    /// Function signature by entry node: parameters and results.
    fsigs: BTreeMap<usize, FnShape>,
    /// Function name -> entry node.
    funcs: BTreeMap<String, usize>,
}

#[derive(Clone, Default, PartialEq)]
struct FnShape {
    params: Vec<(String, ValueType)>,
    results: Vec<(String, ValueType)>,
}

fn typed_ports(ports: &[Port], direction: PortDirection) -> Option<Vec<(String, ValueType)>> {
    ports
        .iter()
        .filter(|p| p.direction == direction)
        .map(|p| ValueType::from_port_type(&p.ty).map(|t| (p.name.clone(), t)))
        .collect()
}

fn build(
    doc: &GraphDocument,
    sigs: Option<&dyn Signatures>,
) -> Result<Program, Vec<GraphDiagnostic>> {
    let mut g = G::new(doc);
    let flow = analyze(&mut g);
    if !g.diags.is_empty() {
        return Err(g.diags);
    }
    let mut cg = Cg::new(&g, &flow, sigs);
    match cg.generate() {
        Ok(program) => Ok(program),
        Err(()) => Err(cg.diags),
    }
}

fn data_inputs(g: &G, i: usize) -> Vec<(String, usize, String)> {
    let mut found = Vec::new();
    for port_def in &g.n[i].ports {
        if port_def.direction != PortDirection::In || port_def.ty == PortType::Flow {
            continue;
        }
        for (p, pp) in g.inc[i].get(&port_def.name).into_iter().flatten() {
            found.push((port_def.name.clone(), *p, pp.clone()));
        }
    }
    found
}
