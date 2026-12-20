//! Graph kinds: the node-type registry and rules one domain layers on the model.
use crate::{
    diagnostic::GraphDiagnostic,
    model::{
        GraphDocument, GraphNode, MAX_EDGES, MAX_NODES, MAX_VARIABLES, Port, PortDirection,
        PortType,
    },
};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// Declares a port of a node type.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PortDef {
    /// The port as it appears on nodes of this type (name, direction, type).
    #[serde(flatten)]
    pub port: Port,
    /// Completeness (not structure): an unconnected required port is reported by
    /// full validation as `graph.port.unconnected`.
    pub required: bool,
    /// Palette and tooltip text; empty when undocumented.
    pub description: String,
}

impl PortDef {
    fn new(name: &str, direction: PortDirection, ty: PortType) -> Self {
        Self {
            port: Port {
                name: name.to_owned(),
                direction,
                ty,
                multiple: false,
            },
            required: false,
            description: String::new(),
        }
    }
    /// An input port named `name` carrying `ty`.
    #[must_use]
    pub fn input(name: &str, ty: PortType) -> Self {
        Self::new(name, PortDirection::In, ty)
    }
    /// An output port named `name` carrying `ty`.
    #[must_use]
    pub fn output(name: &str, ty: PortType) -> Self {
        Self::new(name, PortDirection::Out, ty)
    }
    /// Allows more than one edge on this port.
    #[must_use]
    pub fn multiple(mut self) -> Self {
        self.port.multiple = true;
        self
    }
    /// Marks the port as required for full validation.
    #[must_use]
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }
    /// Sets the palette and tooltip text.
    #[must_use]
    pub fn describe(mut self, text: &str) -> Self {
        self.description = text.to_owned();
        self
    }
}

/// Value category of a node parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ParamType {
    /// A JSON boolean.
    Bool,
    /// A JSON integer, checked against `ParamDef::min`/`max`.
    Int,
    /// A finite JSON number, checked against `ParamDef::min`/`max`.
    Float,
    /// A JSON string no longer than `ParamDef::max_len`.
    String,
    /// A JSON array of three numbers, each checked against `ParamDef::min`/`max`.
    Vec3,
    /// One of `ParamDef::choices`.
    Enum,
    /// The name of a document variable, optionally restricted by type.
    Variable,
    /// Any JSON value within the size limits; the domain interprets it.
    Json,
}

/// Declares a parameter of a node type.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ParamDef {
    /// Parameter key in `GraphNode::params`.
    pub name: String,
    /// Value category the parameter accepts.
    #[serde(rename = "type")]
    pub ty: ParamType,
    /// Completeness: a missing required parameter is `graph.param.missing`.
    pub required: bool,
    /// Value used when a node omits the parameter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// Smallest accepted number for `Int`, `Float` and `Vec3` parameters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    /// Largest accepted number for `Int`, `Float` and `Vec3` parameters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// Longest accepted string (default 256).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_len: Option<usize>,
    /// Accepted values of an [`ParamType::Enum`] parameter.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// For [`ParamType::Variable`]: accepted variable types (empty = any data type).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variable_types: Vec<PortType>,
    /// Palette and inspector text; empty when undocumented.
    pub description: String,
}

impl ParamDef {
    /// An optional parameter named `name` of type `ty`, with no default or bounds.
    #[must_use]
    pub fn new(name: &str, ty: ParamType) -> Self {
        Self {
            name: name.to_owned(),
            ty,
            required: false,
            default: None,
            min: None,
            max: None,
            max_len: None,
            choices: Vec::new(),
            variable_types: Vec::new(),
            description: String::new(),
        }
    }
    /// Marks the parameter as required for full validation.
    #[must_use]
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }
    /// Sets the value used when a node omits the parameter.
    #[must_use]
    pub fn default_value(mut self, value: Value) -> Self {
        self.default = Some(value);
        self
    }
    /// Sets the inclusive numeric bounds.
    #[must_use]
    pub fn range(mut self, min: f64, max: f64) -> Self {
        self.min = Some(min);
        self.max = Some(max);
        self
    }
    /// Sets the longest accepted string.
    #[must_use]
    pub fn max_len(mut self, len: usize) -> Self {
        self.max_len = Some(len);
        self
    }
    /// Sets the accepted values of an enum parameter.
    #[must_use]
    pub fn choices(mut self, choices: &[&str]) -> Self {
        self.choices = choices.iter().map(|c| (*c).to_owned()).collect();
        self
    }
    /// Restricts a variable parameter to variables of these types.
    #[must_use]
    pub fn variable_types(mut self, types: &[PortType]) -> Self {
        self.variable_types = types.to_vec();
        self
    }
    /// Sets the palette and inspector text.
    #[must_use]
    pub fn describe(mut self, text: &str) -> Self {
        self.description = text.to_owned();
        self
    }
}

/// Declares one node type: its ports, parameters and palette metadata.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NodeTypeDef {
    /// Type name nodes refer to through `GraphNode::node_type`.
    pub name: String,
    /// Palette group for editors, for example `composite` or `task`.
    pub category: String,
    /// Palette and tooltip text.
    pub description: String,
    /// Declared ports, in palette order.
    pub ports: Vec<PortDef>,
    /// Declared parameters, in inspector order.
    pub params: Vec<ParamDef>,
    /// Marks the entry node of a `single_root` kind.
    pub root: bool,
    /// Whether a node of this type may carry ports beyond the declared ones.
    pub extensible: bool,
}

impl NodeTypeDef {
    /// A node type without ports or parameters.
    #[must_use]
    pub fn new(name: &str, category: &str, description: &str) -> Self {
        Self {
            name: name.to_owned(),
            category: category.to_owned(),
            description: description.to_owned(),
            ports: Vec::new(),
            params: Vec::new(),
            root: false,
            extensible: false,
        }
    }
    /// Appends a port declaration.
    #[must_use]
    pub fn port(mut self, port: PortDef) -> Self {
        self.ports.push(port);
        self
    }
    /// Appends a parameter declaration.
    #[must_use]
    pub fn param(mut self, param: ParamDef) -> Self {
        self.params.push(param);
        self
    }
    /// Marks the type as the entry node of a `single_root` kind.
    #[must_use]
    pub fn root(mut self) -> Self {
        self.root = true;
        self
    }
    /// Lets nodes of this type carry ports beyond the declared ones.
    #[must_use]
    pub fn extensible(mut self) -> Self {
        self.extensible = true;
        self
    }
    /// The declared parameter named `name`, if any.
    pub fn param_def(&self, name: &str) -> Option<&ParamDef> {
        self.params.iter().find(|p| p.name == name)
    }
    /// The declared port named `name`, if any.
    pub fn port_def(&self, name: &str) -> Option<&PortDef> {
        self.ports.iter().find(|p| p.port.name == name)
    }
    /// The declared ports as document ports.
    pub fn declared_ports(&self) -> Vec<Port> {
        self.ports.iter().map(|p| p.port.clone()).collect()
    }
    /// The node's parameter values with declared defaults filled in; keys sorted.
    pub fn effective_params(&self, node: &GraphNode) -> BTreeMap<String, Value> {
        let mut values: BTreeMap<String, Value> = self
            .params
            .iter()
            .filter_map(|p| p.default.clone().map(|d| (p.name.clone(), d)))
            .collect();
        values.extend(node.params.iter().map(|(k, v)| (k.clone(), v.clone())));
        values
    }
}

/// All node types of one graph kind, ordered by name.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct NodeTypeRegistry {
    types: BTreeMap<String, NodeTypeDef>,
}

impl NodeTypeRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    /// Adds a type; a duplicate name or duplicate port/param names are rejected.
    ///
    /// # Errors
    ///
    /// Returns a message when `def` repeats a port or parameter name, or when a type
    /// with the same name is already registered. The registry is unchanged then.
    pub fn register(&mut self, def: NodeTypeDef) -> Result<(), String> {
        let unique = |names: Vec<&str>| {
            let mut sorted = names.clone();
            sorted.sort_unstable();
            sorted.dedup();
            sorted.len() == names.len()
        };
        if !unique(def.ports.iter().map(|p| p.port.name.as_str()).collect())
            || !unique(def.params.iter().map(|p| p.name.as_str()).collect())
        {
            return Err(format!(
                "node type {} repeats a port or param name",
                def.name
            ));
        }
        if self.types.contains_key(&def.name) {
            return Err(format!("node type {} is already registered", def.name));
        }
        self.types.insert(def.name.clone(), def);
        Ok(())
    }
    /// Builder form of [`register`](Self::register), for registries declared in code.
    ///
    /// # Panics
    ///
    /// Panics when [`register`](Self::register) rejects `def` (a duplicate
    /// declaration is a programming error, which tests of the owning kind catch).
    #[must_use]
    pub fn with(mut self, def: NodeTypeDef) -> Self {
        let name = def.name.clone();
        self.register(def)
            .unwrap_or_else(|e| panic!("invalid node registry {name}: {e}"));
        self
    }
    /// The type named `name`, if registered.
    pub fn get(&self, name: &str) -> Option<&NodeTypeDef> {
        self.types.get(name)
    }
    /// Every registered type, ordered by name.
    pub fn iter(&self) -> impl Iterator<Item = &NodeTypeDef> {
        self.types.values()
    }
    /// Number of registered types.
    pub fn len(&self) -> usize {
        self.types.len()
    }
    /// Whether no type is registered.
    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }
}

/// Size bounds of a kind; each is clamped to the crate's hard ceiling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct GraphLimits {
    /// Most nodes a document may hold (clamped to [`MAX_NODES`]).
    pub max_nodes: usize,
    /// Most edges a document may hold (clamped to [`MAX_EDGES`]).
    pub max_edges: usize,
    /// Most variables a document may hold (clamped to [`MAX_VARIABLES`]).
    pub max_variables: usize,
}

impl Default for GraphLimits {
    fn default() -> Self {
        Self {
            max_nodes: MAX_NODES,
            max_edges: MAX_EDGES,
            max_variables: MAX_VARIABLES,
        }
    }
}

impl GraphLimits {
    pub(crate) fn effective(self) -> Self {
        Self {
            max_nodes: self.max_nodes.min(MAX_NODES),
            max_edges: self.max_edges.min(MAX_EDGES),
            max_variables: self.max_variables.min(MAX_VARIABLES),
        }
    }
}

/// Kind-specific semantic checks run by full validation after the generic ones
/// pass, typically by compiling the document. Must be pure and deterministic.
pub type KindCheck = fn(&GraphDocument) -> Vec<GraphDiagnostic>;

/// A graph domain: its name, structural rules and node types.
///
/// ```
/// use engine_graph::{GraphKind, NodeTypeDef, NodeTypeRegistry, PortDef, PortType};
///
/// let registry = NodeTypeRegistry::new()
///     .with(
///         NodeTypeDef::new("start", "flow", "Entry")
///             .root()
///             .port(PortDef::output("next", PortType::Flow)),
///     )
///     .with(
///         NodeTypeDef::new("step", "flow", "One step")
///             .port(PortDef::input("prev", PortType::Flow)),
///     );
/// let kind = GraphKind::new("demo", "Demo graphs", registry).single_root();
/// assert_eq!(kind.registry.len(), 2);
/// assert!(kind.registry.get("start").is_some_and(|def| def.root));
/// ```
#[derive(Clone, Debug)]
pub struct GraphKind {
    /// Kind name documents select through `GraphDocument::kind`.
    pub name: String,
    /// Human-readable summary for schema tools.
    pub description: String,
    /// When false, any directed cycle is `graph.cycle`.
    pub allow_cycles: bool,
    /// When true, exactly one node of a `root` type must exist and every node
    /// must be reachable from it along edges.
    pub single_root: bool,
    /// Size bounds documents of this kind must respect.
    pub limits: GraphLimits,
    /// Types variables of this kind may have; empty means any data type.
    pub variable_types: Vec<PortType>,
    /// Node types documents of this kind may use.
    pub registry: NodeTypeRegistry,
    /// Optional domain check run by full validation.
    pub check: Option<KindCheck>,
}

impl GraphKind {
    /// An acyclic kind without a root rule, default limits and no domain check.
    #[must_use]
    pub fn new(name: &str, description: &str, registry: NodeTypeRegistry) -> Self {
        Self {
            name: name.to_owned(),
            description: description.to_owned(),
            allow_cycles: false,
            single_root: false,
            limits: GraphLimits::default(),
            variable_types: Vec::new(),
            registry,
            check: None,
        }
    }
    /// Permits directed cycles.
    #[must_use]
    pub fn allow_cycles(mut self) -> Self {
        self.allow_cycles = true;
        self
    }
    /// Requires exactly one root node from which every node is reachable.
    #[must_use]
    pub fn single_root(mut self) -> Self {
        self.single_root = true;
        self
    }
    /// Sets the size bounds (each still clamped to the crate ceiling).
    #[must_use]
    pub fn limits(mut self, limits: GraphLimits) -> Self {
        self.limits = limits;
        self
    }
    /// Restricts the types document variables may have.
    #[must_use]
    pub fn variable_types(mut self, types: &[PortType]) -> Self {
        self.variable_types = types.to_vec();
        self
    }
    /// Sets the domain check run by full validation.
    #[must_use]
    pub fn check(mut self, check: KindCheck) -> Self {
        self.check = Some(check);
        self
    }
    /// Serializable description for schema tools and editor palettes.
    pub fn info(&self) -> GraphKindInfo<'_> {
        GraphKindInfo {
            name: &self.name,
            description: &self.description,
            allow_cycles: self.allow_cycles,
            single_root: self.single_root,
            limits: self.limits.effective(),
            variable_types: &self.variable_types,
            node_types: self.registry.iter().collect(),
        }
    }
}

/// Borrowed, serializable view of a [`GraphKind`] (node types ordered by name).
#[derive(Debug, Serialize)]
pub struct GraphKindInfo<'a> {
    /// See [`GraphKind::name`].
    pub name: &'a str,
    /// See [`GraphKind::description`].
    pub description: &'a str,
    /// See [`GraphKind::allow_cycles`].
    pub allow_cycles: bool,
    /// See [`GraphKind::single_root`].
    pub single_root: bool,
    /// The effective limits, already clamped to the crate ceilings.
    pub limits: GraphLimits,
    /// See [`GraphKind::variable_types`].
    pub variable_types: &'a [PortType],
    /// Every node type of the kind, ordered by name.
    pub node_types: Vec<&'a NodeTypeDef>,
}
