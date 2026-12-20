//! Coded diagnostics. Codes are stable API; messages are for humans.
use serde::{Deserialize, Serialize};

/// Most diagnostics one validation returns before it reports truncation.
pub const MAX_DIAGNOSTICS: usize = 100;

/// One problem found in a document or rejected edit.
///
/// `path` locates the problem by identity, not by array index, so it stays valid
/// while edits reorder arrays: `/nodes/<id>`, `/nodes/<id>/params/<name>`,
/// `/nodes/<id>/ports/<name>`, `/edges/<node>.<port>-><node>.<port>`,
/// `/variables/<name>`, `/metadata/<key>`. The empty path is the document.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct GraphDiagnostic {
    /// Stable machine-readable code, one of [`codes`].
    pub code: String,
    /// Identity-based location; empty for the whole document.
    pub path: String,
    /// Human-readable explanation; wording may change between releases.
    pub message: String,
}

impl GraphDiagnostic {
    /// A diagnostic with `code` at `path`.
    #[must_use]
    pub fn new(code: &str, path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            path: path.into(),
            message: message.into(),
        }
    }
}

/// Every diagnostic code this crate emits.
pub mod codes {
    /// The input is not a well-formed document (JSON syntax, field types, unknown fields).
    pub const DOCUMENT_MALFORMED: &str = "graph.document.malformed";
    /// The serialized document exceeds [`MAX_DOCUMENT_BYTES`](crate::MAX_DOCUMENT_BYTES).
    pub const DOCUMENT_TOO_LARGE: &str = "graph.document.too_large";
    /// More problems exist than [`MAX_DIAGNOSTICS`](crate::MAX_DIAGNOSTICS) allows; always
    /// the last entry.
    pub const DIAGNOSTICS_TRUNCATED: &str = "graph.diagnostics.truncated";
    /// The document version is not [`GRAPH_VERSION`](crate::GRAPH_VERSION).
    pub const VERSION_UNSUPPORTED: &str = "graph.version.unsupported";
    /// The document names a different kind than the one validating it.
    pub const KIND_MISMATCH: &str = "graph.kind.mismatch";
    /// The document has more nodes than the kind's limit.
    pub const LIMIT_NODES: &str = "graph.limit.nodes";
    /// The document has more edges than the kind's limit.
    pub const LIMIT_EDGES: &str = "graph.limit.edges";
    /// The document has more variables than the kind's limit.
    pub const LIMIT_VARIABLES: &str = "graph.limit.variables";
    /// A node carries more than [`MAX_PORTS_PER_NODE`](crate::MAX_PORTS_PER_NODE) ports.
    pub const LIMIT_PORTS: &str = "graph.limit.ports";
    /// A node carries more than [`MAX_PARAMS_PER_NODE`](crate::MAX_PARAMS_PER_NODE) params.
    pub const LIMIT_PARAMS: &str = "graph.limit.params";
    /// An embedded JSON value or text is too deep, too large or too long.
    pub const LIMIT_VALUE: &str = "graph.limit.value";
    /// The document has more than [`MAX_METADATA`](crate::MAX_METADATA) metadata entries.
    pub const LIMIT_METADATA: &str = "graph.limit.metadata";
    /// An edit batch has more than [`MAX_EDITS`](crate::MAX_EDITS) edits.
    pub const LIMIT_EDITS: &str = "graph.limit.edits";
    /// A node id is empty, too long or has characters outside `[A-Za-z0-9_.-]`.
    pub const NODE_ID_INVALID: &str = "graph.node.id_invalid";
    /// Two nodes share one id.
    pub const NODE_DUPLICATE: &str = "graph.node.duplicate";
    /// A node's type is not in the kind's registry.
    pub const NODE_UNKNOWN_TYPE: &str = "graph.node.unknown_type";
    /// A node's explicit ports disagree with its type's declaration.
    pub const NODE_PORTS_MISMATCH: &str = "graph.node.ports_mismatch";
    /// A node position is not finite or lies outside the canvas bounds.
    pub const NODE_POSITION_INVALID: &str = "graph.node.position_invalid";
    /// A node of a `single_root` kind is not reachable from the root.
    pub const NODE_UNREACHABLE: &str = "graph.node.unreachable";
    /// Two ports of one node share a name.
    pub const PORT_DUPLICATE: &str = "graph.port.duplicate";
    /// A required port has no edge (full validation only).
    pub const PORT_UNCONNECTED: &str = "graph.port.unconnected";
    /// A node sets a parameter its type does not declare.
    pub const PARAM_UNKNOWN: &str = "graph.param.unknown";
    /// A parameter value has the wrong JSON type.
    pub const PARAM_TYPE: &str = "graph.param.type";
    /// A parameter value is out of range, too long or not one of the choices.
    pub const PARAM_RANGE: &str = "graph.param.range";
    /// A required parameter is missing (full validation only).
    pub const PARAM_MISSING: &str = "graph.param.missing";
    /// A variable parameter names no variable, or one of a rejected type.
    pub const PARAM_VARIABLE: &str = "graph.param.variable";
    /// An edge endpoint names a node that does not exist.
    pub const EDGE_UNKNOWN_NODE: &str = "graph.edge.unknown_node";
    /// An edge endpoint names a port its node does not have.
    pub const EDGE_UNKNOWN_PORT: &str = "graph.edge.unknown_port";
    /// An edge does not run from an `Out` port to an `In` port.
    pub const EDGE_DIRECTION: &str = "graph.edge.direction";
    /// The target port type does not accept the source port type.
    pub const EDGE_TYPE_MISMATCH: &str = "graph.edge.type_mismatch";
    /// Two edges connect the same pair of ports.
    pub const EDGE_DUPLICATE: &str = "graph.edge.duplicate";
    /// A port without `multiple` has more than one edge.
    pub const EDGE_MULTIPLE: &str = "graph.edge.multiple";
    /// The graph has a directed cycle and its kind forbids them.
    pub const CYCLE: &str = "graph.cycle";
    /// A `single_root` kind has no root node.
    pub const ROOT_MISSING: &str = "graph.root.missing";
    /// A `single_root` kind has more than one root node.
    pub const ROOT_MULTIPLE: &str = "graph.root.multiple";
    /// A variable name is empty, too long or has invalid characters.
    pub const VARIABLE_NAME_INVALID: &str = "graph.variable.name_invalid";
    /// Two variables share one name.
    pub const VARIABLE_DUPLICATE: &str = "graph.variable.duplicate";
    /// A variable type is not a data type the kind allows.
    pub const VARIABLE_TYPE: &str = "graph.variable.type";
    /// A variable default does not conform to the variable's type.
    pub const VARIABLE_DEFAULT: &str = "graph.variable.default";
    /// A metadata key is empty, too long or has invalid characters.
    pub const METADATA_KEY_INVALID: &str = "graph.metadata.key_invalid";
    /// An edit names a node that does not exist.
    pub const EDIT_NODE_MISSING: &str = "graph.edit.node_missing";
    /// An edit removes an edge that does not exist.
    pub const EDIT_EDGE_MISSING: &str = "graph.edit.edge_missing";
    /// An edit names a variable that does not exist.
    pub const EDIT_VARIABLE_MISSING: &str = "graph.edit.variable_missing";
    /// An edit inserts at an index beyond the end of its array.
    pub const EDIT_INDEX: &str = "graph.edit.index";

    /// Every code above, for coverage checks and documentation.
    pub const ALL: &[&str] = &[
        DOCUMENT_MALFORMED,
        DOCUMENT_TOO_LARGE,
        DIAGNOSTICS_TRUNCATED,
        VERSION_UNSUPPORTED,
        KIND_MISMATCH,
        LIMIT_NODES,
        LIMIT_EDGES,
        LIMIT_VARIABLES,
        LIMIT_PORTS,
        LIMIT_PARAMS,
        LIMIT_VALUE,
        LIMIT_METADATA,
        LIMIT_EDITS,
        NODE_ID_INVALID,
        NODE_DUPLICATE,
        NODE_UNKNOWN_TYPE,
        NODE_PORTS_MISMATCH,
        NODE_POSITION_INVALID,
        NODE_UNREACHABLE,
        PORT_DUPLICATE,
        PORT_UNCONNECTED,
        PARAM_UNKNOWN,
        PARAM_TYPE,
        PARAM_RANGE,
        PARAM_MISSING,
        PARAM_VARIABLE,
        EDGE_UNKNOWN_NODE,
        EDGE_UNKNOWN_PORT,
        EDGE_DIRECTION,
        EDGE_TYPE_MISMATCH,
        EDGE_DUPLICATE,
        EDGE_MULTIPLE,
        CYCLE,
        ROOT_MISSING,
        ROOT_MULTIPLE,
        VARIABLE_NAME_INVALID,
        VARIABLE_DUPLICATE,
        VARIABLE_TYPE,
        VARIABLE_DEFAULT,
        METADATA_KEY_INVALID,
        EDIT_NODE_MISSING,
        EDIT_EDGE_MISSING,
        EDIT_VARIABLE_MISSING,
        EDIT_INDEX,
    ];
}

/// Collects diagnostics up to [`MAX_DIAGNOSTICS`], then marks truncation.
#[derive(Default)]
pub(crate) struct Sink {
    items: Vec<GraphDiagnostic>,
    truncated: bool,
}

impl Sink {
    pub fn push(&mut self, code: &str, path: impl Into<String>, message: impl Into<String>) {
        if self.items.len() + 1 < MAX_DIAGNOSTICS {
            self.items.push(GraphDiagnostic::new(code, path, message));
        } else {
            self.truncated = true;
        }
    }
    pub fn finish(mut self) -> Vec<GraphDiagnostic> {
        if self.truncated {
            self.items.push(GraphDiagnostic::new(
                codes::DIAGNOSTICS_TRUNCATED,
                "",
                format!(
                    "more than {} problems; fix these first",
                    MAX_DIAGNOSTICS - 1
                ),
            ));
        }
        self.items
    }
}
