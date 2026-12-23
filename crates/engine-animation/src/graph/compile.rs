use super::{BlendSpace1D, BlendSpace2D, RetargetClip};
use engine_graph::{GraphDiagnostic, GraphDocument, GraphNode, PortType, Strictness};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub(super) enum Node {
    Output(usize),
    Clip {
        id: String,
        speed: f32,
        looping: bool,
    },
    RetargetClip(RetargetClip),
    Blend {
        a: usize,
        b: usize,
        parameter: String,
    },
    One {
        inputs: Vec<usize>,
        parameter: String,
        space: BlendSpace1D,
    },
    Two {
        inputs: Vec<usize>,
        x: String,
        y: String,
        space: BlendSpace2D,
    },
    Ik {
        input: usize,
        chain: [usize; 3],
        limits: crate::ik::BendLimits,
        target: String,
        pole: String,
        weight: String,
    },
    Machine {
        inputs: Vec<usize>,
        initial: usize,
        transitions: Vec<Transition>,
    },
}
impl Node {
    pub(super) fn playback(&self) -> Option<(&str, f32, bool)> {
        match self {
            Self::Clip { id, speed, looping } => Some((id, *speed, *looping)),
            Self::RetargetClip(spec) => Some((&spec.clip, spec.speed, spec.looping)),
            _ => None,
        }
    }
    pub fn inputs(&self) -> Vec<usize> {
        match self {
            Self::Output(i) => vec![*i],
            Self::Ik { input, .. } => vec![*input],
            Self::Clip { .. } | Self::RetargetClip(_) => vec![],
            Self::Blend { a, b, .. } => vec![*a, *b],
            Self::One { inputs, .. } | Self::Two { inputs, .. } | Self::Machine { inputs, .. } => {
                inputs.clone()
            }
        }
    }
}
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operator {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TransitionDocument {
    from: String,
    to: String,
    parameter: String,
    op: Operator,
    value: Value,
    duration: f32,
}
#[derive(Clone, Debug)]
pub(super) struct Transition {
    pub from: usize,
    pub to: usize,
    pub parameter: String,
    pub op: Operator,
    pub value: Value,
    pub duration: f32,
}
impl Transition {
    pub fn matches(&self, parameters: &BTreeMap<String, Value>) -> bool {
        let a = &parameters[&self.parameter];
        match self.op {
            Operator::Eq => {
                a == &self.value
                    || a.as_f64()
                        .zip(self.value.as_f64())
                        .is_some_and(|(a, b)| a == b)
            }
            Operator::Ne => {
                !(a == &self.value
                    || a.as_f64()
                        .zip(self.value.as_f64())
                        .is_some_and(|(a, b)| a == b))
            }
            Operator::Gt => a.as_f64() > self.value.as_f64(),
            Operator::Ge => a.as_f64() >= self.value.as_f64(),
            Operator::Lt => a.as_f64() < self.value.as_f64(),
            Operator::Le => a.as_f64() <= self.value.as_f64(),
        }
    }
}
/// Immutable, fully validated graph. Clip assets are resolved by the host.
#[derive(Clone, Debug)]
pub struct Graph {
    pub(super) nodes: Vec<Node>,
    pub(super) order: Vec<usize>,
    pub(super) output: usize,
    pub(super) parameters: BTreeMap<String, Value>,
    clips: BTreeSet<String>,
}
impl Graph {
    /// Validates `document` against the `animation` kind and compiles it.
    ///
    /// # Errors
    ///
    /// Every structural diagnostic of [`engine_graph::validate`](fn@engine_graph::validate), or else the first
    /// semantic one (code `animation.graph.invalid`), such as a bad blend space, IK chain,
    /// state machine, retarget map or pose cycle.
    pub fn compile(document: &GraphDocument) -> Result<Self, Vec<GraphDiagnostic>> {
        let mut kind = super::kind();
        kind.check = None;
        let errors = engine_graph::validate(document, &kind, Strictness::Complete);
        if !errors.is_empty() {
            return Err(errors);
        }
        compile_semantics(document).map_err(|error| vec![error])
    }
    /// Whether the graph has IK or retarget nodes and so needs a skeleton binding.
    #[must_use]
    pub fn requires_skeleton(&self) -> bool {
        self.nodes
            .iter()
            .any(|node| matches!(node, Node::Ik { .. } | Node::RetargetClip(_)))
    }
    /// Sorted, deduplicated clip asset IDs the graph plays.
    pub fn clip_ids(&self) -> impl Iterator<Item = &str> {
        self.clips.iter().map(String::as_str)
    }
    /// Authored parameter defaults by variable name.
    #[must_use]
    pub fn parameter_defaults(&self) -> &BTreeMap<String, Value> {
        &self.parameters
    }
}
fn problem(path: &str, message: impl Into<String>) -> GraphDiagnostic {
    GraphDiagnostic::new("animation.graph.invalid", path, message)
}
fn parsed<T: serde::de::DeserializeOwned>(
    params: &BTreeMap<String, Value>,
    name: &str,
    path: &str,
) -> Result<T, GraphDiagnostic> {
    serde_json::from_value(params.get(name).cloned().unwrap_or(Value::Null))
        .map_err(|e| problem(&format!("{path}/params/{name}"), e.to_string()))
}
pub(super) fn valid_parameter(default: &Value, value: &Value) -> bool {
    let number = |value: &Value| {
        value
            .as_f64()
            .is_some_and(|v| v.is_finite() && v.abs() <= f64::from(f32::MAX))
    };
    if default.is_boolean() {
        value.is_boolean()
    } else if default.is_array() {
        value
            .as_array()
            .is_some_and(|v| v.len() == 3 && v.iter().all(number))
    } else {
        number(value)
    }
}
pub(super) fn compile_semantics(document: &GraphDocument) -> Result<Graph, GraphDiagnostic> {
    let kind = super::kind();
    let parameters = parameter_defaults(document)?;
    let ids: BTreeMap<_, _> = document
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let outputs: Vec<_> = document
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.node_type == "output")
        .map(|(i, _)| i)
        .collect();
    let [output] = outputs[..] else {
        return Err(problem("/nodes", "exactly one output node is required"));
    };
    let mut nodes = Vec::new();
    let mut clips = BTreeSet::new();
    for node in &document.nodes {
        let path = format!("/nodes/{}", node.id);
        let definition = kind
            .registry
            .get(&node.node_type)
            .ok_or_else(|| problem(&path, "unknown node type"))?;
        let scope = Scope {
            document,
            node,
            ids: &ids,
            params: definition.effective_params(node),
            path,
            parameters: &parameters,
        };
        nodes.push(scope.compile(&mut clips)?);
    }
    check_rig_counts(&nodes)?;
    let order = pose_order(&nodes, output)?;
    Ok(Graph {
        nodes,
        order,
        output,
        parameters,
        clips,
    })
}
/// Authored variable defaults, with type defaults for variables that omit one.
fn parameter_defaults(
    document: &GraphDocument,
) -> Result<BTreeMap<String, Value>, GraphDiagnostic> {
    let mut parameters = BTreeMap::new();
    for variable in &document.variables {
        let default = variable
            .default
            .clone()
            .unwrap_or_else(|| match variable.ty {
                PortType::Bool => Value::Bool(false),
                PortType::Vec3 => serde_json::json!([0., 0., 0.]),
                _ => Value::from(0.),
            });
        if !valid_parameter(&default, &default) {
            return Err(problem(
                &format!("/variables/{}", variable.name),
                "parameter is outside finite f32 range",
            ));
        }
        parameters.insert(variable.name.clone(), default);
    }
    Ok(parameters)
}
/// One authored node being compiled, with its effective params and diagnostic path.
struct Scope<'a> {
    document: &'a GraphDocument,
    node: &'a GraphNode,
    ids: &'a BTreeMap<&'a str, usize>,
    params: BTreeMap<String, Value>,
    path: String,
    parameters: &'a BTreeMap<String, Value>,
}
impl Scope<'_> {
    fn problem(&self, message: impl Into<String>) -> GraphDiagnostic {
        problem(&self.path, message)
    }
    fn parsed<T: serde::de::DeserializeOwned>(&self, name: &str) -> Result<T, GraphDiagnostic> {
        parsed(&self.params, name, &self.path)
    }
    fn incoming(&self, port: &str) -> Vec<usize> {
        self.document
            .edges
            .iter()
            .filter(|e| e.to.node == self.node.id && e.to.port == port)
            .map(|e| self.ids[e.from.node.as_str()])
            .collect()
    }
    fn input(&self, port: &str) -> Result<usize, GraphDiagnostic> {
        match self.incoming(port)[..] {
            [value] => Ok(value),
            _ => Err(self.problem(format!("exactly one {port} input required"))),
        }
    }
    /// The name of a float graph variable bound by the `name` param.
    fn parameter(&self, name: &str) -> Result<String, GraphDiagnostic> {
        let name: String = self.parsed(name)?;
        if !self.parameters.get(&name).is_some_and(Value::is_number) {
            return Err(self.problem("float parameter required"));
        }
        Ok(name)
    }
    /// The name of a vec3 graph variable bound by the `name` param.
    fn vector(&self, name: &str) -> Result<String, GraphDiagnostic> {
        let variable: String = self.parsed(name)?;
        if !self.parameters.get(&variable).is_some_and(Value::is_array) {
            return Err(self.problem("IK requires a vec3 parameter"));
        }
        Ok(variable)
    }
    fn compile(&self, clips: &mut BTreeSet<String>) -> Result<Node, GraphDiagnostic> {
        Ok(match self.node.node_type.as_str() {
            "output" => Node::Output(self.input("pose")?),
            "clip" => {
                let id: String = self.parsed("clip")?;
                if id.is_empty() || id.chars().any(char::is_control) {
                    return Err(self.problem("clip asset id is empty or invalid"));
                }
                clips.insert(id.clone());
                Node::Clip {
                    id,
                    speed: self.parsed("speed")?,
                    looping: self.parsed("looping")?,
                }
            }
            "retarget_clip" => self.retarget_clip(clips)?,
            "blend" => Node::Blend {
                a: self.input("a")?,
                b: self.input("b")?,
                parameter: self.parameter("parameter")?,
            },
            "blend1d" => self.blend1d()?,
            "blend2d" => self.blend2d()?,
            "ik_two_bone" => self.ik()?,
            "state_machine" => self.state_machine()?,
            _ => return Err(self.problem("unknown animation node")),
        })
    }
    fn retarget_clip(&self, clips: &mut BTreeSet<String>) -> Result<Node, GraphDiagnostic> {
        let clip: String = self.parsed("clip")?;
        let source_rig: String = self.parsed("source_rig")?;
        let target_rig: String = self.parsed("target_rig")?;
        if [&clip, &source_rig, &target_rig]
            .iter()
            .any(|id| id.is_empty() || id.chars().any(char::is_control))
        {
            return Err(self.problem("retarget asset identifier is empty or invalid"));
        }
        let mapping: crate::retarget::RetargetDefinition = self.parsed("mapping")?;
        mapping
            .validate()
            .map_err(|e| self.problem(e.to_string()))?;
        clips.insert(clip.clone());
        Ok(Node::RetargetClip(RetargetClip {
            clip,
            source_rig,
            target_rig,
            mapping,
            speed: self.parsed("speed")?,
            looping: self.parsed("looping")?,
        }))
    }
    fn blend1d(&self) -> Result<Node, GraphDiagnostic> {
        let positions: Vec<f32> = self.parsed("positions")?;
        let inputs = self.incoming("samples");
        if inputs.len() != positions.len() {
            return Err(self.problem("blend1d positions and ordered sample inputs differ"));
        }
        Ok(Node::One {
            inputs,
            parameter: self.parameter("parameter")?,
            space: BlendSpace1D::new(positions).map_err(|e| self.problem(e.to_string()))?,
        })
    }
    fn blend2d(&self) -> Result<Node, GraphDiagnostic> {
        let positions: Vec<[f32; 2]> = self.parsed("positions")?;
        let triangles: Vec<[usize; 3]> = self.parsed("triangles")?;
        let inputs = self.incoming("samples");
        if inputs.len() != positions.len() {
            return Err(self.problem("blend2d positions and ordered sample inputs differ"));
        }
        Ok(Node::Two {
            inputs,
            x: self.parameter("x")?,
            y: self.parameter("y")?,
            space: BlendSpace2D::new(positions, triangles)
                .map_err(|e| self.problem(e.to_string()))?,
        })
    }
    fn ik(&self) -> Result<Node, GraphDiagnostic> {
        let chain = [
            self.parsed("root")?,
            self.parsed("mid")?,
            self.parsed("end")?,
        ];
        if chain.iter().collect::<BTreeSet<_>>().len() != 3 {
            return Err(self.problem("IK joint indices must be distinct"));
        }
        let weight = self.parameter("weight")?;
        if !self.parameters[&weight]
            .as_f64()
            .is_some_and(|v| (0.0..=1.).contains(&v))
        {
            return Err(self.problem("IK weight default must be in 0..1"));
        }
        let limits = crate::ik::BendLimits::new(self.parsed("min_bend")?, self.parsed("max_bend")?)
            .map_err(|e| self.problem(e.to_string()))?;
        Ok(Node::Ik {
            input: self.input("input")?,
            chain,
            limits,
            target: self.vector("target")?,
            pole: self.vector("pole")?,
            weight,
        })
    }
    fn state_machine(&self) -> Result<Node, GraphDiagnostic> {
        let states: Vec<String> = self.parsed("states")?;
        let inputs = self.incoming("states");
        if states.len() != inputs.len()
            || states.is_empty()
            || states.len() > 64
            || states.iter().any(|s| !engine_graph::valid_name(s))
            || states.iter().collect::<BTreeSet<_>>().len() != states.len()
        {
            return Err(self.problem("state names must be unique and match 1..64 ordered inputs"));
        }
        let state_index = |name: &str| {
            states
                .iter()
                .position(|s| s == name)
                .ok_or_else(|| self.problem(format!("unknown state {name}")))
        };
        let initial = state_index(&self.parsed::<String>("initial")?)?;
        let authored: Vec<TransitionDocument> = self.parsed("transitions")?;
        if authored.len() > 128 {
            return Err(self.problem("transition limit exceeded"));
        }
        let transitions = authored
            .into_iter()
            .map(|t| {
                let from = state_index(&t.from)?;
                let to = state_index(&t.to)?;
                self.transition(t, from, to)
            })
            .collect::<Result<_, _>>()?;
        Ok(Node::Machine {
            inputs,
            initial,
            transitions,
        })
    }
    fn transition(
        &self,
        t: TransitionDocument,
        from: usize,
        to: usize,
    ) -> Result<Transition, GraphDiagnostic> {
        let default = self
            .parameters
            .get(&t.parameter)
            .ok_or_else(|| self.problem("unknown transition parameter"))?;
        if from == to
            || default.is_array()
            || !valid_parameter(default, &t.value)
            || (default.is_boolean() && !matches!(t.op, Operator::Eq | Operator::Ne))
            || !t.duration.is_finite()
            || !(0.0..=60.).contains(&t.duration)
        {
            return Err(self.problem("invalid transition condition, state or duration"));
        }
        Ok(Transition {
            from,
            to,
            parameter: t.parameter,
            op: t.op,
            value: t.value,
            duration: t.duration,
        })
    }
}
/// Retarget graphs bind at most 16 source rigs and one target rig.
fn check_rig_counts(nodes: &[Node]) -> Result<(), GraphDiagnostic> {
    let mut sources = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for node in nodes {
        if let Node::RetargetClip(spec) = node {
            sources.insert(spec.source_rig.as_str());
            targets.insert(spec.target_rig.as_str());
        }
    }
    if sources.len() > 16 || targets.len() > 1 {
        return Err(problem(
            "/nodes",
            "retarget graph requires at most 16 source rigs and one target rig",
        ));
    }
    Ok(())
}
/// Dependency-first evaluation order from `output`; every node must contribute.
fn pose_order(nodes: &[Node], output: usize) -> Result<Vec<usize>, GraphDiagnostic> {
    fn visit(
        i: usize,
        nodes: &[Node],
        marks: &mut [u8],
        order: &mut Vec<usize>,
    ) -> Result<(), GraphDiagnostic> {
        if marks[i] == 2 {
            return Ok(());
        }
        if marks[i] == 1 {
            return Err(problem("/edges", "pose dependency cycle"));
        }
        marks[i] = 1;
        for input in nodes[i].inputs() {
            visit(input, nodes, marks, order)?;
        }
        marks[i] = 2;
        order.push(i);
        Ok(())
    }
    let mut marks = vec![0; nodes.len()];
    let mut order = Vec::new();
    visit(output, nodes, &mut marks, &mut order)?;
    if order.len() != nodes.len() {
        return Err(problem("/nodes", "every node must contribute to output"));
    }
    Ok(order)
}
