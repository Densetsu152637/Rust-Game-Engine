//! The serde JSON document model shared by every graph domain.
//!
//! A [`GraphDocument`] is plain data: nodes with typed ports, edges between ports,
//! typed variables and free-form metadata. What the nodes *mean* is decided by the
//! document's [`GraphKind`](crate::GraphKind); this module knows nothing about it.
use crate::diagnostic::{GraphDiagnostic, codes};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, fmt};

/// Document format version written and accepted by this crate.
pub const GRAPH_VERSION: u32 = 1;
/// Largest accepted serialized document.
pub const MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;
/// Hard node ceiling; a [`GraphKind`](crate::GraphKind) may only lower it.
pub const MAX_NODES: usize = 4096;
/// Hard edge ceiling; a kind may only lower it.
pub const MAX_EDGES: usize = 16384;
/// Hard variable ceiling; a kind may only lower it.
pub const MAX_VARIABLES: usize = 256;
/// Most ports one node may carry.
pub const MAX_PORTS_PER_NODE: usize = 64;
/// Most params one node may carry.
pub const MAX_PARAMS_PER_NODE: usize = 64;
/// Most metadata entries a document may carry.
pub const MAX_METADATA: usize = 64;
/// Longest node id, port name, variable name or param name.
pub const MAX_NAME_LEN: usize = 64;

/// Stable node identifier, unique within one document.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub String);

impl NodeId {
    /// The id as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl From<&str> for NodeId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}
impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether a port receives or produces connections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortDirection {
    /// Receives edges.
    In,
    /// Produces edges.
    Out,
}

/// Value category carried by a port or stored in a variable.
///
/// `Flow` ports carry control flow (tree parent/child links, execution order) and
/// connect only to other `Flow` ports. `Any` connects to every data type.
/// `Custom` names a domain-private type that only matches itself.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PortType {
    /// Control flow; connects only to `Flow`.
    Flow,
    /// A boolean.
    Bool,
    /// An integer; widens to `Float`.
    Int,
    /// A floating-point number.
    Float,
    /// A string.
    String,
    /// A three-component vector.
    Vec3,
    /// An authored entity id.
    Entity,
    /// Any data type.
    Any,
    /// A domain-private type that only matches itself.
    Custom(String),
}

impl PortType {
    /// Whether a value of type `from` may feed a port of this type.
    ///
    /// Equal types connect; `Any` connects to any non-`Flow` type; `Int` widens to
    /// `Float`; `Flow` connects only to `Flow`.
    pub fn accepts(&self, from: &PortType) -> bool {
        match (from, self) {
            (PortType::Flow, PortType::Flow) => true,
            (PortType::Flow, _) | (_, PortType::Flow) => false,
            (PortType::Any, _) | (_, PortType::Any) => true,
            (PortType::Int, PortType::Float) => true,
            (a, b) => a == b,
        }
    }
    /// Whether the type can hold a stored value (variables, blackboard keys).
    pub fn is_data(&self) -> bool {
        !matches!(self, PortType::Flow)
    }
}

/// One connection point of a node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Port {
    /// Port name, unique on its node.
    pub name: String,
    /// Whether the port receives or produces edges.
    pub direction: PortDirection,
    /// Value category the port carries.
    #[serde(rename = "type")]
    pub ty: PortType,
    /// Whether more than one edge may attach to this port.
    #[serde(default)]
    pub multiple: bool,
}

/// A node instance. `ports` may be omitted: the registry's declaration of
/// `node_type` is then the node's port list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphNode {
    /// Identifier, unique within the document.
    pub id: NodeId,
    /// Name of the node's type in the kind's registry.
    pub node_type: String,
    /// Explicit port list; empty means the declared ports.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<Port>,
    /// Parameter values by name; omitted ones take their declared defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
    /// Editor canvas position; never interpreted by runtimes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 2]>,
}

/// Address of one port on one node.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortRef {
    /// The node carrying the port.
    pub node: NodeId,
    /// The port name on that node.
    pub port: String,
}

impl PortRef {
    /// The port `port` of node `node`.
    #[must_use]
    pub fn new(node: &str, port: &str) -> Self {
        Self {
            node: node.into(),
            port: port.to_owned(),
        }
    }
}

/// A directed connection from an `Out` port to an `In` port.
///
/// The order of edges leaving one port is the order in `GraphDocument::edges`;
/// domains use it as child or execution order.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphEdge {
    /// The `Out` port the edge leaves.
    pub from: PortRef,
    /// The `In` port the edge enters.
    pub to: PortRef,
}

/// A named, typed document variable (a blackboard key for behavior trees).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphVariable {
    /// Variable name, unique within the document.
    pub name: String,
    /// Data type of the variable's values.
    #[serde(rename = "type")]
    pub ty: PortType,
    /// Initial value; must conform to `ty`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// Editor text; empty when undocumented.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// A complete graph asset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphDocument {
    /// Format version; must equal [`GRAPH_VERSION`].
    pub version: u32,
    /// Selects the [`GraphKind`](crate::GraphKind), for example `behavior_tree`.
    pub kind: String,
    /// Node instances.
    #[serde(default)]
    pub nodes: Vec<GraphNode>,
    /// Connections; the order of edges leaving one port is significant.
    #[serde(default)]
    pub edges: Vec<GraphEdge>,
    /// Typed document variables.
    #[serde(default)]
    pub variables: Vec<GraphVariable>,
    /// Free-form entries keyed by valid names (editor state, authoring notes).
    #[serde(default)]
    pub metadata: BTreeMap<String, Value>,
}

impl GraphDocument {
    /// An empty document of `kind` at the current format version.
    #[must_use]
    pub fn new(kind: &str) -> Self {
        Self {
            version: GRAPH_VERSION,
            kind: kind.to_owned(),
            nodes: Vec::new(),
            edges: Vec::new(),
            variables: Vec::new(),
            metadata: BTreeMap::new(),
        }
    }

    /// Parses a document, refusing oversized input and unknown fields.
    ///
    /// Parsing checks only the JSON shape; run [`validate`](crate::validate()) for the
    /// kind's rules.
    ///
    /// ```
    /// use engine_graph::{GraphDocument, codes};
    ///
    /// let doc = GraphDocument::from_json(br#"{"version": 1, "kind": "demo"}"#).unwrap();
    /// assert_eq!(doc.kind, "demo");
    /// assert_eq!(GraphDocument::from_json(&doc.to_json_pretty().into_bytes()), Ok(doc));
    ///
    /// let err = GraphDocument::from_json(br#"{"version": 1, "kind": "demo", "extra": 0}"#);
    /// assert_eq!(err.unwrap_err().code, codes::DOCUMENT_MALFORMED);
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a [`codes::DOCUMENT_TOO_LARGE`] diagnostic when `bytes` exceeds
    /// [`MAX_DOCUMENT_BYTES`], and [`codes::DOCUMENT_MALFORMED`] when it is not a
    /// well-formed document (bad JSON, wrong field types, unknown fields).
    pub fn from_json(bytes: &[u8]) -> Result<Self, GraphDiagnostic> {
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(GraphDiagnostic::new(
                codes::DOCUMENT_TOO_LARGE,
                "",
                format!("graph document exceeds {MAX_DOCUMENT_BYTES} bytes"),
            ));
        }
        serde_json::from_slice(bytes)
            .map_err(|e| GraphDiagnostic::new(codes::DOCUMENT_MALFORMED, "", e.to_string()))
    }

    /// Parses a document already held as a JSON value.
    ///
    /// # Errors
    ///
    /// Returns a [`codes::DOCUMENT_MALFORMED`] diagnostic when `value` is not a
    /// well-formed document. Unlike [`from_json`](Self::from_json) it applies no size
    /// limit, because the value is already in memory.
    pub fn from_value(value: Value) -> Result<Self, GraphDiagnostic> {
        serde_json::from_value(value)
            .map_err(|e| GraphDiagnostic::new(codes::DOCUMENT_MALFORMED, "", e.to_string()))
    }

    /// Stable pretty JSON (struct field order, sorted maps) ending in a newline.
    ///
    /// # Panics
    ///
    /// Never in practice: serialization can only fail for non-string map keys or a
    /// failing custom `Serialize`, and a document has neither.
    pub fn to_json_pretty(&self) -> String {
        #[allow(clippy::expect_used, reason = "documented invariant on the same line")]
        let mut text =
            serde_json::to_string_pretty(self).expect("invariant: string-keyed maps only");
        text.push('\n');
        text
    }

    /// The first node with id `id`, if any.
    pub fn node(&self, id: &str) -> Option<&GraphNode> {
        self.nodes.iter().find(|n| n.id.as_str() == id)
    }
    /// The first variable named `name`, if any.
    pub fn variable(&self, name: &str) -> Option<&GraphVariable> {
        self.variables.iter().find(|v| v.name == name)
    }
}

/// Read-only lookup tables over a document: node positions and the edges at each
/// port in document order. Built once by validators and compilers.
pub struct GraphIndex<'a> {
    document: &'a GraphDocument,
    nodes: BTreeMap<&'a str, usize>,
    outgoing: PortEdges<'a>,
    incoming: PortEdges<'a>,
}

type PortEdges<'a> = BTreeMap<&'a str, BTreeMap<&'a str, Vec<&'a GraphEdge>>>;

impl<'a> GraphIndex<'a> {
    /// Builds the tables for `document` in one pass over its nodes and edges.
    #[must_use]
    pub fn new(document: &'a GraphDocument) -> Self {
        let mut nodes = BTreeMap::new();
        for (index, node) in document.nodes.iter().enumerate() {
            nodes.entry(node.id.as_str()).or_insert(index);
        }
        let mut outgoing: PortEdges<'a> = BTreeMap::new();
        let mut incoming: PortEdges<'a> = BTreeMap::new();
        for edge in &document.edges {
            outgoing
                .entry(edge.from.node.as_str())
                .or_default()
                .entry(edge.from.port.as_str())
                .or_default()
                .push(edge);
            incoming
                .entry(edge.to.node.as_str())
                .or_default()
                .entry(edge.to.port.as_str())
                .or_default()
                .push(edge);
        }
        Self {
            document,
            nodes,
            outgoing,
            incoming,
        }
    }
    /// The first node with id `id`, if any.
    pub fn node(&self, id: &str) -> Option<&'a GraphNode> {
        self.nodes.get(id).map(|&i| &self.document.nodes[i])
    }
    /// Position of the first node with this id in `GraphDocument::nodes`.
    pub fn position(&self, id: &str) -> Option<usize> {
        self.nodes.get(id).copied()
    }
    /// Edges leaving `node.port`, in document order.
    pub fn outgoing(&self, node: &str, port: &str) -> &[&'a GraphEdge] {
        self.outgoing
            .get(node)
            .and_then(|ports| ports.get(port))
            .map_or(&[], Vec::as_slice)
    }
    /// Edges entering `node.port`, in document order.
    pub fn incoming(&self, node: &str, port: &str) -> &[&'a GraphEdge] {
        self.incoming
            .get(node)
            .and_then(|ports| ports.get(port))
            .map_or(&[], Vec::as_slice)
    }
    /// Target node ids of the edges leaving `node.port`, in document order.
    pub fn targets(&self, node: &str, port: &str) -> Vec<&'a str> {
        self.outgoing(node, port)
            .iter()
            .map(|e| e.to.node.as_str())
            .collect()
    }
}
