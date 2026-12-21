//! The deterministic, bounded executor.
use crate::data::{Data, Instance};
use crate::graph::{Diagnostic, Edge, Graph, Node};
use crate::registry::{NodeContext, NodeDefinition, Outputs, Params, Registry, RunSettings};
use crate::rng::derive_seed;
use crate::surface::Surface;
use crate::validate::{topological_order, validate};
use std::collections::{BTreeMap, BTreeSet};

/// Per-node summary of a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeReport {
    /// Node id.
    pub id: String,
    /// Node kind.
    pub kind: String,
    /// Points produced by the node (0 when it has no point output).
    pub points: usize,
    /// Instances produced by the node.
    pub instances: usize,
}

/// Result of a successful run.
#[derive(Clone, Debug)]
pub struct RunResult {
    /// Instances of all sink spawners (instance outputs nobody consumes), in execution order.
    pub instances: Vec<Instance>,
    /// One report per node in execution order.
    pub nodes: Vec<NodeReport>,
    /// Every node's outputs by node id then port name, for inspection and custom consumers.
    pub outputs: BTreeMap<String, BTreeMap<String, Data>>,
}

/// Failure of [`run`]: the validation problems, or the one problem that stopped execution.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{}", join(&self.diagnostics))]
pub struct RunError {
    /// What went wrong, each with a stable code.
    pub diagnostics: Vec<Diagnostic>,
}

impl RunError {
    fn at(diagnostic: Diagnostic) -> Self {
        Self {
            diagnostics: vec![diagnostic],
        }
    }
}

fn join(diagnostics: &[Diagnostic]) -> String {
    let lines: Vec<String> = diagnostics.iter().map(ToString::to_string).collect();
    lines.join("; ")
}

/// Validates then executes `graph` against `surface`.
///
/// Nodes run in a fixed topological order (ties by node id) and each draws randomness only
/// from [`derive_seed`]`(settings.seed, node id)`, so the result is a pure function of
/// `(graph, settings, surface)`. Output sizes are bounded by `settings.limits`.
///
/// # Errors
///
/// A [`RunError`] holding every [`validate`] diagnostic when the graph is invalid; otherwise
/// the single diagnostic that stopped execution: a node's own [`NodeError`](crate::NodeError),
/// `pcg.node.bad_output` when a node did not produce a declared output, or `pcg.limit.points`
/// / `pcg.limit.instances` when an output exceeds `settings.limits`.
pub fn run(
    graph: &Graph,
    registry: &Registry,
    surface: &dyn Surface,
    settings: &RunSettings,
) -> Result<RunResult, RunError> {
    let diagnostics = validate(graph, registry);
    if !diagnostics.is_empty() {
        return Err(RunError { diagnostics });
    }
    let order = topological_order(graph).map_err(|cycle| {
        RunError::at(Diagnostic::new(
            "pcg.graph.cycle",
            format!("graph contains a cycle through: {}", cycle.join(", ")),
        ))
    })?;
    let nodes: BTreeMap<&str, &Node> = graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut incoming: BTreeMap<&str, Vec<&Edge>> = BTreeMap::new();
    let mut consumed: BTreeSet<(&str, &str)> = BTreeSet::new();
    for edge in &graph.edges {
        incoming
            .entry(edge.to.node.as_str())
            .or_default()
            .push(edge);
        consumed.insert((edge.from.node.as_str(), edge.from.port.as_str()));
    }
    let mut outputs: BTreeMap<String, BTreeMap<String, Data>> = BTreeMap::new();
    let mut reports = Vec::new();
    let mut instances = Vec::new();
    for id in order {
        let (node, definition) = resolve(id, &nodes, registry)?;
        let inputs = gather_inputs(id, incoming.get(id), &outputs)?;
        let produced = execute(node, definition, &inputs, surface, settings, registry)?;
        let (points, spawned) = account(id, &produced, &consumed, settings, &mut instances)?;
        reports.push(NodeReport {
            id: id.to_owned(),
            kind: node.kind.clone(),
            points,
            instances: spawned,
        });
        outputs.insert(id.to_owned(), produced);
    }
    Ok(RunResult {
        instances,
        nodes: reports,
        outputs,
    })
}

/// The node and definition of a validated node id.
fn resolve<'g>(
    id: &str,
    nodes: &BTreeMap<&str, &'g Node>,
    registry: &'g Registry,
) -> Result<(&'g Node, &'g NodeDefinition), RunError> {
    nodes
        .get(id)
        .and_then(|node| Some((*node, registry.definition(&node.kind)?)))
        .ok_or_else(|| {
            // Unreachable after validation: ids come from the graph, kinds were checked.
            RunError::at(
                Diagnostic::new("pcg.node.unknown_kind", "node kind is not registered").at_node(id),
            )
        })
}

/// Collects the values on the node's connected inputs from upstream outputs.
fn gather_inputs(
    id: &str,
    edges: Option<&Vec<&Edge>>,
    outputs: &BTreeMap<String, BTreeMap<String, Data>>,
) -> Result<BTreeMap<String, Data>, RunError> {
    let mut inputs = BTreeMap::new();
    for edge in edges.into_iter().flatten() {
        let data = outputs
            .get(edge.from.node.as_str())
            .and_then(|o| o.get(&edge.from.port))
            .cloned()
            .ok_or_else(|| {
                RunError::at(
                    Diagnostic::new(
                        "pcg.node.missing_output",
                        format!(
                            "upstream `{}.{}` produced no value",
                            edge.from.node, edge.from.port
                        ),
                    )
                    .at_node(id),
                )
            })?;
        inputs.insert(edge.to.port.clone(), data);
    }
    Ok(inputs)
}

/// Runs the node function and checks it produced every declared output with its type.
fn execute(
    node: &Node,
    definition: &NodeDefinition,
    inputs: &BTreeMap<String, Data>,
    surface: &dyn Surface,
    settings: &RunSettings,
    registry: &Registry,
) -> Result<Outputs, RunError> {
    let id = node.id.as_str();
    let function = registry.function(&node.kind).ok_or_else(|| {
        RunError::at(
            Diagnostic::new("pcg.node.unknown_kind", "node kind is not registered").at_node(id),
        )
    })?;
    let ctx = NodeContext {
        node_id: id,
        seed: derive_seed(settings.seed, id),
        params: Params { node, definition },
        inputs,
        surface,
        run: settings,
    };
    let produced = function(&ctx).map_err(|e| RunError::at(e.into_diagnostic(id)))?;
    for spec in &definition.outputs {
        match produced.get(&spec.name) {
            Some(data) if data.port_type() == spec.ty => {}
            _ => {
                return Err(RunError::at(
                    Diagnostic::new(
                        "pcg.node.bad_output",
                        format!("node did not produce a {:?} on `{}`", spec.ty, spec.name),
                    )
                    .at_node(id)
                    .at_port(&spec.name),
                ));
            }
        }
    }
    Ok(produced)
}

/// Enforces the output limits, appends sink instances to `instances` and returns the node's
/// `(points, instances)` counts.
fn account(
    id: &str,
    produced: &Outputs,
    consumed: &BTreeSet<(&str, &str)>,
    settings: &RunSettings,
    instances: &mut Vec<Instance>,
) -> Result<(usize, usize), RunError> {
    let limits = settings.limits;
    let (mut point_count, mut instance_count) = (0, 0);
    for (port, data) in produced {
        match data {
            Data::Points(p) => {
                point_count += p.len();
                if p.len() > limits.max_points {
                    return Err(limit_error(id, "points", p.len(), limits.max_points));
                }
            }
            Data::Instances(list) => {
                instance_count += list.len();
                if list.len() > limits.max_instances {
                    return Err(limit_error(
                        id,
                        "instances",
                        list.len(),
                        limits.max_instances,
                    ));
                }
                if !consumed.contains(&(id, port.as_str())) {
                    instances.extend(list.iter().cloned());
                    if instances.len() > limits.max_instances {
                        return Err(limit_error(
                            id,
                            "instances",
                            instances.len(),
                            limits.max_instances,
                        ));
                    }
                }
            }
            Data::Field(_) => {}
        }
    }
    Ok((point_count, instance_count))
}

fn limit_error(node: &str, what: &str, count: usize, limit: usize) -> RunError {
    RunError::at(
        Diagnostic::new(
            &format!("pcg.limit.{what}"),
            format!("{count} {what} exceed the limit of {limit}"),
        )
        .at_node(node),
    )
}
