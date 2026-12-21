//! The serializable graph model: nodes with typed ports, edges and parameters.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Current on-disk graph format version.
pub const GRAPH_VERSION: u32 = 1;
/// Maximum nodes in one graph.
pub const MAX_NODES: usize = 512;
/// Maximum edges in one graph.
pub const MAX_EDGES: usize = 2048;
/// Maximum length of a node id.
pub const MAX_ID_LEN: usize = 64;

fn current_version() -> u32 {
    GRAPH_VERSION
}

/// One end of an edge: a named port on a node.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortRef {
    /// Node id.
    pub node: String,
    /// Port name on that node.
    pub port: String,
}

impl PortRef {
    /// A reference to `port` on `node`.
    #[must_use]
    pub fn new(node: &str, port: &str) -> Self {
        Self {
            node: node.into(),
            port: port.into(),
        }
    }
}

/// A directed connection from an output port to an input port.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    /// Output port the data comes from.
    pub from: PortRef,
    /// Input port the data goes to.
    pub to: PortRef,
}

/// A graph node: a stable id, a registered kind and typed parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    /// Stable id (1..=64 characters of `[A-Za-z0-9_.-]`); it also seeds the node's randomness.
    pub id: String,
    /// Registered kind name.
    pub kind: String,
    /// Explicit parameter values; unset parameters use the kind's defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

/// A procedural generation graph.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Graph {
    /// On-disk format version ([`GRAPH_VERSION`]).
    #[serde(default = "current_version")]
    pub version: u32,
    /// Graph seed; each node derives its own stream from this and its id.
    #[serde(default)]
    pub seed: u64,
    /// Nodes in authoring order (execution order is topological, not this order).
    #[serde(default)]
    pub nodes: Vec<Node>,
    /// Connections between node ports.
    #[serde(default)]
    pub edges: Vec<Edge>,
}

impl Default for Graph {
    fn default() -> Self {
        Self {
            version: GRAPH_VERSION,
            seed: 0,
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }
}

/// A precise problem found in a graph or while running it.
///
/// It is also the error type of graph parsing and editing ([`Graph::from_json`],
/// [`apply_edit`](crate::apply_edit)), so callers can forward its stable `code`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{}", self.render())]
pub struct Diagnostic {
    /// Stable machine-readable code, e.g. `pcg.edge.type_mismatch`.
    pub code: String,
    /// Node the problem is located at, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// Port (of `node`) the problem is located at, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    /// Human-readable description.
    pub message: String,
}

impl Diagnostic {
    /// A diagnostic with no location.
    #[must_use]
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            node: None,
            port: None,
            message: message.into(),
        }
    }
    /// Locates the diagnostic at `node`.
    #[must_use]
    pub fn at_node(mut self, node: &str) -> Self {
        self.node = Some(node.into());
        self
    }
    /// Locates the diagnostic at `port` of its node.
    #[must_use]
    pub fn at_port(mut self, port: &str) -> Self {
        self.port = Some(port.into());
        self
    }
    /// `code [node.port]: message`, omitting the location parts that are unset.
    fn render(&self) -> String {
        let location = match (&self.node, &self.port) {
            (Some(node), Some(port)) => format!(" [{node}.{port}]"),
            (Some(node), None) => format!(" [{node}]"),
            (None, _) => String::new(),
        };
        format!("{}{location}: {}", self.code, self.message)
    }
}

impl Graph {
    /// An empty graph with `seed`.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            ..Self::default()
        }
    }
    /// Parses a graph, rejecting newer format versions.
    ///
    /// # Errors
    ///
    /// A [`Diagnostic`] with code `pcg.graph.parse` for malformed JSON or unknown fields, or
    /// `pcg.graph.version` for a version this build does not read.
    pub fn from_json(text: &str) -> Result<Self, Diagnostic> {
        let graph: Graph = serde_json::from_str(text)
            .map_err(|e| Diagnostic::new("pcg.graph.parse", e.to_string()))?;
        if graph.version == 0 || graph.version > GRAPH_VERSION {
            return Err(Diagnostic::new(
                "pcg.graph.version",
                format!(
                    "graph version {} is unsupported (this build reads 1..={GRAPH_VERSION})",
                    graph.version
                ),
            ));
        }
        Ok(graph)
    }
    /// Pretty JSON for the graph.
    ///
    /// # Panics
    ///
    /// Never in practice: a graph is plain string-keyed data, which always serializes.
    pub fn to_json(&self) -> String {
        #[allow(clippy::expect_used)] // Invariant: string-keyed plain data always serializes.
        serde_json::to_string_pretty(self).expect("graph is plain data")
    }
    /// The seed a run uses for `instance_seed` (a volume's or caller's seed): the graph seed
    /// and the instance seed are mixed so neither can cancel the other.
    pub fn seed_for(&self, instance_seed: u64) -> u64 {
        crate::rng::derive_seed(self.seed, &instance_seed.to_string())
    }
    /// The node with `id`.
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }
}
