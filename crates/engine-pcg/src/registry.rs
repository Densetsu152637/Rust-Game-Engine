//! Node kinds: port/parameter definitions and the functions that execute them.
use crate::data::Data;
use crate::error::PcgError;
use crate::graph::{Diagnostic, Node};
use crate::surface::{Aabb, Surface};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Type of data carried by a port. Edges must connect equal types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PortType {
    /// A point set ([`Data::Points`]).
    Points,
    /// A scalar field ([`Data::Field`]).
    Field,
    /// Spawned instances ([`Data::Instances`]).
    Instances,
}

/// Declared input or output port.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PortSpec {
    /// Port name, unique among the inputs (or outputs) of one kind.
    pub name: String,
    /// Type of data the port carries.
    #[serde(rename = "type")]
    pub ty: PortType,
    /// Only meaningful for inputs: an unconnected required input is a validation error.
    pub required: bool,
}

impl PortSpec {
    /// A port that must be connected (for inputs) or is always produced (for outputs).
    #[must_use]
    pub fn required(name: &str, ty: PortType) -> Self {
        Self {
            name: name.into(),
            ty,
            required: true,
        }
    }
    /// An input that may stay unconnected.
    #[must_use]
    pub fn optional(name: &str, ty: PortType) -> Self {
        Self {
            name: name.into(),
            ty,
            required: false,
        }
    }
}

/// Parameter type with its accepted range.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ParamType {
    /// Finite number in `[min, max]`.
    Float {
        /// Smallest accepted value.
        min: f64,
        /// Largest accepted value.
        max: f64,
    },
    /// Integer in `[min, max]`.
    Int {
        /// Smallest accepted value.
        min: i64,
        /// Largest accepted value.
        max: i64,
    },
    /// `true` or `false`.
    Bool,
    /// String of at most 256 bytes.
    Str,
    /// One of a fixed list of strings.
    Enum {
        /// The accepted strings.
        values: Vec<String>,
    },
    /// Array of three numbers in `[min, max]`.
    Vec3 {
        /// Smallest accepted component.
        min: f64,
        /// Largest accepted component.
        max: f64,
    },
    /// Spawner entry list: `[{asset, kind: prefab|mesh, weight}]`.
    Entries,
}

/// Declared parameter with default.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ParamSpec {
    /// Parameter name, unique within one kind.
    pub name: String,
    /// Accepted type and range.
    #[serde(flatten)]
    pub ty: ParamType,
    /// Value used when a node does not set the parameter.
    pub default: Value,
}

impl ParamSpec {
    /// A number parameter in `[min, max]`.
    #[must_use]
    pub fn float(name: &str, default: f64, min: f64, max: f64) -> Self {
        Self::make(name, ParamType::Float { min, max }, json!(default))
    }
    /// An integer parameter in `[min, max]`.
    #[must_use]
    pub fn int(name: &str, default: i64, min: i64, max: i64) -> Self {
        Self::make(name, ParamType::Int { min, max }, json!(default))
    }
    /// A boolean parameter.
    #[must_use]
    pub fn boolean(name: &str, default: bool) -> Self {
        Self::make(name, ParamType::Bool, json!(default))
    }
    /// A string parameter of at most 256 bytes.
    #[must_use]
    pub fn string(name: &str, default: &str) -> Self {
        Self::make(name, ParamType::Str, json!(default))
    }
    /// A parameter that takes one of `values`.
    #[must_use]
    pub fn choice(name: &str, values: &[&str], default: &str) -> Self {
        Self::make(
            name,
            ParamType::Enum {
                values: values.iter().map(|v| (*v).to_owned()).collect(),
            },
            json!(default),
        )
    }
    /// A three-component vector parameter with each component in `[min, max]`.
    #[must_use]
    pub fn vec3(name: &str, default: [f64; 3], min: f64, max: f64) -> Self {
        Self::make(name, ParamType::Vec3 { min, max }, json!(default))
    }
    /// A spawner entry list. Its default (the empty list) is invalid, so nodes must set it.
    #[must_use]
    pub fn entries(name: &str) -> Self {
        Self::make(name, ParamType::Entries, json!([]))
    }
    fn make(name: &str, ty: ParamType, default: Value) -> Self {
        Self {
            name: name.into(),
            ty,
            default,
        }
    }

    /// Checks `value` against this parameter's type and range.
    ///
    /// # Errors
    ///
    /// [`PcgError::InvalidParam`] when `value` has the wrong JSON type, lies outside the
    /// declared range, or (for entries) is not a well-formed entry list.
    pub fn check(&self, value: &Value) -> Result<(), PcgError> {
        self.check_reason(value).map_err(PcgError::param)
    }

    fn check_reason(&self, value: &Value) -> Result<(), String> {
        match &self.ty {
            ParamType::Float { min, max } => match value.as_f64() {
                Some(v) if v.is_finite() && v >= *min && v <= *max => Ok(()),
                Some(v) => Err(format!("{v} is outside {min}..={max}")),
                None => Err("expected a number".into()),
            },
            ParamType::Int { min, max } => match value.as_i64() {
                Some(v) if v >= *min && v <= *max => Ok(()),
                Some(v) => Err(format!("{v} is outside {min}..={max}")),
                None => Err("expected an integer".into()),
            },
            ParamType::Bool => value
                .is_boolean()
                .then_some(())
                .ok_or_else(|| "expected a boolean".into()),
            ParamType::Str => match value.as_str() {
                Some(s) if s.len() <= 256 => Ok(()),
                Some(_) => Err("string longer than 256 bytes".into()),
                None => Err("expected a string".into()),
            },
            ParamType::Enum { values } => match value.as_str() {
                Some(s) if values.iter().any(|v| v == s) => Ok(()),
                Some(s) => Err(format!("`{s}` is not one of {}", values.join(", "))),
                None => Err("expected a string".into()),
            },
            ParamType::Vec3 { min, max } => {
                let items = value.as_array().filter(|a| a.len() == 3);
                let Some(items) = items else {
                    return Err("expected an array of three numbers".into());
                };
                for item in items {
                    match item.as_f64() {
                        Some(v) if v.is_finite() && v >= *min && v <= *max => {}
                        _ => return Err(format!("components must be numbers in {min}..={max}")),
                    }
                }
                Ok(())
            }
            ParamType::Entries => check_entries(value),
        }
    }
}

/// Maximum entries in a spawner.
pub const MAX_ENTRIES: usize = 64;

fn check_entries(value: &Value) -> Result<(), String> {
    let items = value.as_array().ok_or("expected an array of entries")?;
    if items.is_empty() || items.len() > MAX_ENTRIES {
        return Err(format!("expected 1..={MAX_ENTRIES} entries"));
    }
    for (i, item) in items.iter().enumerate() {
        let object = item
            .as_object()
            .ok_or_else(|| format!("entry {i} must be an object"))?;
        if let Some(key) = object
            .keys()
            .find(|k| !["asset", "kind", "weight"].contains(&k.as_str()))
        {
            return Err(format!("entry {i} has unknown field `{key}`"));
        }
        match object.get("asset").and_then(Value::as_str) {
            Some(a) if !a.is_empty() && a.len() <= 256 => {}
            _ => return Err(format!("entry {i} needs a non-empty `asset` string")),
        }
        if let Some(kind) = object.get("kind")
            && !matches!(kind.as_str(), Some("prefab" | "mesh"))
        {
            return Err(format!("entry {i} `kind` must be `prefab` or `mesh`"));
        }
        if let Some(weight) = object.get("weight") {
            match weight.as_f64() {
                Some(w) if w.is_finite() && w > 0.0 && w <= 1.0e6 => {}
                _ => return Err(format!("entry {i} `weight` must be in (0, 1e6]")),
            }
        }
    }
    Ok(())
}

/// Declaration of a node kind.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NodeDefinition {
    /// Unique kind name that graph nodes refer to (1..=64 bytes).
    pub kind: String,
    /// Display title.
    pub title: String,
    /// One-line description for palettes and tools.
    pub doc: String,
    /// Input ports.
    pub inputs: Vec<PortSpec>,
    /// Output ports.
    pub outputs: Vec<PortSpec>,
    /// Parameters with defaults.
    pub params: Vec<ParamSpec>,
}

impl NodeDefinition {
    /// The input port called `name`.
    pub fn input(&self, name: &str) -> Option<&PortSpec> {
        self.inputs.iter().find(|p| p.name == name)
    }
    /// The output port called `name`.
    pub fn output(&self, name: &str) -> Option<&PortSpec> {
        self.outputs.iter().find(|p| p.name == name)
    }
    /// The parameter called `name`.
    pub fn param(&self, name: &str) -> Option<&ParamSpec> {
        self.params.iter().find(|p| p.name == name)
    }
}

/// Resolved parameter values of one node (explicit value or declared default).
pub struct Params<'a> {
    /// The node whose explicit values are read.
    pub node: &'a Node,
    /// The node's kind, which supplies the defaults.
    pub definition: &'a NodeDefinition,
}

impl Params<'_> {
    /// The explicit value of `name`, else its default, else `null`.
    pub fn value(&self, name: &str) -> &Value {
        self.node
            .params
            .get(name)
            .or_else(|| self.definition.param(name).map(|p| &p.default))
            .unwrap_or(&Value::Null)
    }
    /// `name` as a number (0 when it is not one).
    pub fn float(&self, name: &str) -> f64 {
        self.value(name).as_f64().unwrap_or(0.0)
    }
    /// `name` as an integer (0 when it is not one).
    pub fn int(&self, name: &str) -> i64 {
        self.value(name).as_i64().unwrap_or(0)
    }
    /// `name` as a boolean (`false` when it is not one).
    pub fn boolean(&self, name: &str) -> bool {
        self.value(name).as_bool().unwrap_or(false)
    }
    /// `name` as a string (empty when it is not one).
    pub fn string(&self, name: &str) -> &str {
        self.value(name).as_str().unwrap_or("")
    }
    /// `name` as three numbers (missing components are 0).
    pub fn vec3(&self, name: &str) -> [f64; 3] {
        let v = self.value(name);
        std::array::from_fn(|i| v.get(i).and_then(Value::as_f64).unwrap_or(0.0))
    }
}

/// Hard limits applied while running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Maximum points any single node may output.
    pub max_points: usize,
    /// Maximum instances any single node may output (and the total result).
    pub max_instances: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_points: 262_144,
            max_instances: 262_144,
        }
    }
}

/// Inputs of one execution of the graph.
#[derive(Clone, Debug)]
pub struct RunSettings {
    /// Effective graph seed (replaces `Graph::seed`).
    pub seed: u64,
    /// Region to generate in, in surface-local coordinates.
    pub bounds: Aabb,
    /// Absolute position of the local origin; noise is sampled at `local + offset`.
    pub domain_offset: [f64; 3],
    /// Output size limits.
    pub limits: Limits,
}

impl RunSettings {
    /// Settings with a zero domain offset and default limits.
    #[must_use]
    pub fn new(seed: u64, bounds: Aabb) -> Self {
        Self {
            seed,
            bounds,
            domain_offset: [0.0; 3],
            limits: Limits::default(),
        }
    }
}

/// Failure raised by a node implementation; [`run`](crate::run) reports it as a
/// [`Diagnostic`] at the failing node.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct NodeError {
    /// Stable machine-readable code, e.g. `pcg.limit.points`.
    pub code: String,
    /// Human-readable description.
    pub message: String,
}

impl NodeError {
    /// An error with an explicit stable `code`.
    #[must_use]
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
    /// A generic node failure (`pcg.node.failed`).
    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        Self::new("pcg.node.failed", message)
    }
    pub(crate) fn into_diagnostic(self, node: &str) -> Diagnostic {
        Diagnostic::new(&self.code, self.message).at_node(node)
    }
}

/// Outputs produced by a node, keyed by output port name.
pub type Outputs = BTreeMap<String, Data>;

/// Everything a node function can see.
pub struct NodeContext<'a> {
    /// Id of the node being executed.
    pub node_id: &'a str,
    /// Seed derived from the graph seed and this node's id.
    pub seed: u64,
    /// The node's resolved parameters.
    pub params: Params<'a>,
    /// Values on connected inputs, by input port name.
    pub inputs: &'a BTreeMap<String, Data>,
    /// The ground being generated on.
    pub surface: &'a dyn Surface,
    /// Settings of the whole run.
    pub run: &'a RunSettings,
}

impl NodeContext<'_> {
    /// The points on input `port`.
    ///
    /// # Errors
    ///
    /// `pcg.node.failed` when `port` carries no points.
    pub fn points(&self, port: &str) -> Result<&Arc<Vec<crate::data::Point>>, NodeError> {
        match self.inputs.get(port) {
            Some(Data::Points(p)) => Ok(p),
            _ => Err(NodeError::failed(format!(
                "input `{port}` has no points connected"
            ))),
        }
    }
    /// The field on input `port`.
    ///
    /// # Errors
    ///
    /// `pcg.node.failed` when `port` carries no field.
    pub fn field(&self, port: &str) -> Result<&Arc<crate::data::Field>, NodeError> {
        match self.inputs.get(port) {
            Some(Data::Field(f)) => Ok(f),
            _ => Err(NodeError::failed(format!(
                "input `{port}` has no field connected"
            ))),
        }
    }
    /// The field on input `port`, if one is connected.
    pub fn optional_field(&self, port: &str) -> Option<&Arc<crate::data::Field>> {
        match self.inputs.get(port) {
            Some(Data::Field(f)) => Some(f),
            _ => None,
        }
    }
    /// Environment for evaluating fields during this run.
    pub fn field_context(&self) -> crate::data::FieldContext<'_> {
        crate::data::FieldContext {
            surface: self.surface,
            domain_offset: self.run.domain_offset,
        }
    }
}

/// Function implementing a node kind.
pub type NodeFn = Arc<dyn Fn(&NodeContext<'_>) -> Result<Outputs, NodeError> + Send + Sync>;

/// All known node kinds. Start from [`Registry::builtin`] and add game-specific kinds with
/// [`Registry::register`].
///
/// The registry is the crate's entry point: build a graph against it, then [`run`](crate::run)
/// the graph on a [`Surface`]. Equal graphs, seeds and surfaces give identical results.
///
/// ```
/// use engine_pcg::{Aabb, FlatSurface, GraphBuilder, Registry, RunSettings, run};
/// use serde_json::json;
///
/// let registry = Registry::builtin();
/// let graph = GraphBuilder::new(&registry, 7)
///     .node("scatter", "random_sampler", [("count", json!(25))])
///     .node("rocks", "spawner", [("entries", json!([{"asset": "rock"}]))])
///     .connect("scatter.points", "rocks.points")
///     .build()
///     .map_err(|problems| problems[0].to_string())?;
/// let settings = RunSettings::new(1, Aabb::new([0.0, -1.0, 0.0], [10.0, 1.0, 10.0]));
/// let first = run(&graph, &registry, &FlatSurface::new(0.0), &settings)?;
/// let again = run(&graph, &registry, &FlatSurface::new(0.0), &settings)?;
/// assert_eq!(first.instances.len(), 25);
/// assert_eq!(first.instances, again.instances);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct Registry {
    kinds: BTreeMap<String, (NodeDefinition, NodeFn)>,
}

impl Registry {
    /// A registry with no node kinds.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            kinds: BTreeMap::new(),
        }
    }
    /// The built-in node library.
    #[must_use]
    pub fn builtin() -> Self {
        let mut registry = Self::empty();
        crate::nodes::register_builtin(&mut registry);
        registry
    }
    /// Adds a node kind. On error the registry is unchanged.
    ///
    /// # Errors
    ///
    /// * [`PcgError::InvalidKind`] when the kind name is empty or longer than 64 bytes.
    /// * [`PcgError::DuplicateKind`] when the kind is already registered.
    /// * [`PcgError::DuplicatePort`] when two inputs or two outputs share a name.
    /// * [`PcgError::InvalidDefault`] when a parameter default fails its own check (entry
    ///   lists are exempt: their empty default forces nodes to set them).
    pub fn register(
        &mut self,
        definition: NodeDefinition,
        run: impl Fn(&NodeContext<'_>) -> Result<Outputs, NodeError> + Send + Sync + 'static,
    ) -> Result<(), PcgError> {
        let kind = &definition.kind;
        if kind.is_empty() || kind.len() > 64 {
            return Err(PcgError::InvalidKind { kind: kind.clone() });
        }
        if self.kinds.contains_key(kind) {
            return Err(PcgError::DuplicateKind { kind: kind.clone() });
        }
        for ports in [&definition.inputs, &definition.outputs] {
            for (i, port) in ports.iter().enumerate() {
                if ports
                    .iter()
                    .skip(i + 1)
                    .any(|other| other.name == port.name)
                {
                    return Err(PcgError::DuplicatePort {
                        kind: kind.clone(),
                        port: port.name.clone(),
                    });
                }
            }
        }
        for param in &definition.params {
            if matches!(param.ty, ParamType::Entries) {
                continue;
            }
            if let Err(reason) = param.check_reason(&param.default) {
                return Err(PcgError::InvalidDefault {
                    kind: kind.clone(),
                    param: param.name.clone(),
                    reason,
                });
            }
        }
        self.kinds
            .insert(definition.kind.clone(), (definition, Arc::new(run)));
        Ok(())
    }
    /// The definition of `kind`.
    pub fn definition(&self, kind: &str) -> Option<&NodeDefinition> {
        self.kinds.get(kind).map(|(d, _)| d)
    }
    /// Every definition, ordered by kind name.
    pub fn definitions(&self) -> impl Iterator<Item = &NodeDefinition> {
        self.kinds.values().map(|(d, _)| d)
    }
    pub(crate) fn function(&self, kind: &str) -> Option<&NodeFn> {
        self.kinds.get(kind).map(|(_, f)| f)
    }
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.kinds.keys()).finish()
    }
}
