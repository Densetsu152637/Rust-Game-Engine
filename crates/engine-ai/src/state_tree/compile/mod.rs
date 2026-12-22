//! Compiles a validated `state_tree` [`GraphDocument`] into an immutable tree.
//!
//! The compiled [`StateTree`] is plain shared data; every agent runs its own
//! [`StateTreeInstance`](super::StateTreeInstance) over one `Arc<StateTree>`.
use super::kind::{self, node};
use crate::{
    behavior_tree::compile::{NativeSite, Operator, Params},
    blackboard::BbValue,
};
use engine_graph::{
    GraphDiagnostic, GraphDocument, GraphIndex, GraphVariable, PortType, Strictness, codes,
    validate,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

mod evaluators;
mod states;
mod transitions;
/// Diagnostic codes added by the state tree compiler.
pub mod st_codes {
    /// The root has no states.
    pub const ROOT_EMPTY: &str = "st.root.empty";
    /// Too many evaluators.
    pub const EVALUATORS_LIMIT: &str = "st.root.evaluators";
    /// A state or the root has too many child states.
    pub const CHILDREN_LIMIT: &str = "st.state.children";
    /// A state has too many tasks.
    pub const TASKS_LIMIT: &str = "st.state.tasks";
    /// A state has too many transitions.
    pub const TRANSITIONS_LIMIT: &str = "st.state.transitions";
    /// A state or transition has too many conditions.
    pub const CONDITIONS_LIMIT: &str = "st.conditions.limit";
    /// States nest too deeply.
    pub const DEPTH: &str = "st.tree.depth";
    /// A state can never be entered.
    pub const UNREACHABLE: &str = "st.state.unreachable";
    /// A transition targets a state that does not exist.
    pub const TARGET_UNKNOWN: &str = "st.transition.target_unknown";
    /// A transition's target settings are invalid.
    pub const TARGET_INVALID: &str = "st.transition.target";
    /// A transition's event name does not match its trigger.
    pub const TRIGGER_EVENT: &str = "st.transition.event";
    /// A condition's comparison value is missing or does not fit the key.
    pub const CONDITION_VALUE: &str = "st.condition.value";
    /// A condition's operator does not apply to the key's type.
    pub const CONDITION_OPERATOR: &str = "st.condition.operator";
    /// A blackboard value does not match the key's declared type.
    pub const VALUE_TYPE: &str = "st.value.type";
    /// A `move_to` task's target is invalid.
    pub const MOVE_TARGET: &str = "st.move_to.target";
    /// An event name is invalid.
    pub const EVENT_NAME: &str = "st.event.name";
    /// An event payload is invalid.
    pub const EVENT_PAYLOAD: &str = "st.event.payload";
    /// A native task name is invalid.
    pub const NATIVE_NAME: &str = "st.native.name";
    /// An evaluator is configured incorrectly.
    pub const EVALUATOR: &str = "st.evaluator.invalid";
    /// Every code above.
    pub const ALL: &[&str] = &[
        ROOT_EMPTY,
        EVALUATORS_LIMIT,
        CHILDREN_LIMIT,
        TASKS_LIMIT,
        TRANSITIONS_LIMIT,
        CONDITIONS_LIMIT,
        DEPTH,
        UNREACHABLE,
        TARGET_UNKNOWN,
        TARGET_INVALID,
        TRIGGER_EVENT,
        CONDITION_VALUE,
        CONDITION_OPERATOR,
        VALUE_TYPE,
        MOVE_TARGET,
        EVENT_NAME,
        EVENT_PAYLOAD,
        NATIVE_NAME,
        EVALUATOR,
    ];
}

/// How a state with children picks its active descendants on entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    /// The first selectable child; a state with children is selectable only
    /// through one of them.
    ChildrenInOrder,
    /// The first selectable child, else the state itself as the leaf.
    ChildrenOrSelf,
    /// The state itself; children are only entered by transitions.
    SelfOnly,
}

/// When a state's own tasks complete the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completion {
    /// The first task to finish completes the state.
    Any,
    /// Every task must finish.
    All,
}

/// What makes a transition a candidate to fire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// The state (or a state below it) completed, either way.
    Completed,
    /// The state completed with success.
    Succeeded,
    /// The state completed with failure.
    Failed,
    /// Every tick.
    Tick,
    /// A named event arrived.
    Event,
}

impl Trigger {
    /// The authored name of the trigger.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "on_completed",
            Self::Succeeded => "on_succeeded",
            Self::Failed => "on_failed",
            Self::Tick => "on_tick",
            Self::Event => "on_event",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    State(usize),
    Parent,
    NextSibling,
    Succeeded,
    Failed,
}

#[derive(Clone, Debug)]
pub(crate) struct Cond {
    pub key: String,
    pub op: Operator,
    pub value: Option<BbValue>,
}

#[derive(Clone, Debug)]
pub(crate) enum MoveTarget {
    Point([f32; 3]),
    Key(String),
}

#[derive(Clone, Debug)]
pub(crate) enum TaskKind {
    Wait { seconds: f64 },
    SetBlackboard { key: String, value: BbValue },
    ClearBlackboard { key: String },
    EmitEvent { event: String, payload: Value },
    MoveTo { target: MoveTarget, timeout: f64 },
    Native(NativeSite),
}

#[derive(Clone, Debug)]
pub(crate) struct TaskDef {
    pub id: String,
    pub considered: bool,
    pub kind: TaskKind,
}

#[derive(Clone, Debug)]
pub(crate) struct StateDef {
    pub id: String,
    pub parent: Option<usize>,
    /// Ancestors above the state; also its index in the active path.
    pub depth: usize,
    pub children: Vec<usize>,
    pub selection: Selection,
    pub completion: Completion,
    pub enter: Vec<Cond>,
    pub tasks: Vec<TaskDef>,
    /// Indexes into [`StateTree::transitions`], in authoring order.
    pub transitions: Vec<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct TransitionDef {
    pub id: String,
    pub owner: usize,
    pub trigger: Trigger,
    pub event: Option<String>,
    pub target: Target,
    /// Target state id before resolution.
    pub state_ref: Option<String>,
    pub priority: u32,
    pub delay: f64,
    pub variance: f64,
    pub conditions: Vec<Cond>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComputeOp {
    Add,
    Sub,
    Mul,
    Min,
    Max,
    Distance,
    Not,
    And,
    Or,
}

#[derive(Clone, Debug)]
pub(crate) enum EvalKind {
    Input {
        input: String,
        key: String,
    },
    Copy {
        from: String,
        key: String,
    },
    Compute {
        op: ComputeOp,
        a: String,
        b: Option<String>,
        key: String,
        /// The destination holds an `Int`.
        int_out: bool,
    },
    Native(NativeSite),
}

#[derive(Clone, Debug)]
pub(crate) struct EvaluatorDef {
    pub id: String,
    pub kind: EvalKind,
}

/// An immutable compiled state tree.
#[derive(Clone, Debug)]
pub struct StateTree {
    pub(crate) states: Vec<StateDef>,
    pub(crate) top: Vec<usize>,
    pub(crate) transitions: Vec<TransitionDef>,
    pub(crate) evaluators: Vec<EvaluatorDef>,
    pub(crate) variables: Vec<GraphVariable>,
    pub(crate) trigger_events: BTreeSet<String>,
    native_sites: usize,
    task_names: BTreeSet<String>,
    evaluator_names: BTreeSet<String>,
    input_names: BTreeSet<String>,
    uses_move_to: bool,
}

impl StateTree {
    /// States in depth-first order (parents before children).
    pub fn state_count(&self) -> usize {
        self.states.len()
    }
    /// Graph node id of the state at `index`.
    pub fn state_id(&self, index: usize) -> Option<&str> {
        self.states.get(index).map(|s| s.id.as_str())
    }
    /// Graph node id of the first state in depth-first order with this id.
    pub fn state_index(&self, id: &str) -> Option<usize> {
        self.states.iter().position(|s| s.id == id)
    }
    /// Number of transitions in the tree.
    pub fn transition_count(&self) -> usize {
        self.transitions.len()
    }
    /// The document variables, which declare the blackboard keys.
    pub fn variables(&self) -> &[GraphVariable] {
        &self.variables
    }
    /// Names of every native task the tree calls.
    pub fn native_task_names(&self) -> &BTreeSet<String> {
        &self.task_names
    }
    /// Names of every native evaluator the tree calls.
    pub fn native_evaluator_names(&self) -> &BTreeSet<String> {
        &self.evaluator_names
    }
    /// Host input names the `copy_evaluator` nodes read.
    pub fn input_names(&self) -> &BTreeSet<String> {
        &self.input_names
    }
    /// Event names that `on_event` transitions react to.
    pub fn trigger_events(&self) -> &BTreeSet<String> {
        &self.trigger_events
    }
    /// Count of native call sites (tasks plus evaluators).
    pub fn native_sites(&self) -> usize {
        self.native_sites
    }
    /// Whether any `move_to` task exists, so hosts can require navigation.
    pub fn uses_move_to(&self) -> bool {
        self.uses_move_to
    }
}

/// Validates `doc` completely, then compiles it.
///
/// # Errors
/// Returns every graph and state tree diagnostic; nothing compiles on error.
pub fn compile(doc: &GraphDocument) -> Result<StateTree, Vec<GraphDiagnostic>> {
    let diagnostics = validate(doc, kind::shared_kind(), Strictness::Complete);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    build(doc)
}

/// The kind's semantic check: compile and report what the generic rules cannot.
pub(crate) fn check_document(doc: &GraphDocument) -> Vec<GraphDiagnostic> {
    build(doc).err().unwrap_or_default()
}

fn build(doc: &GraphDocument) -> Result<StateTree, Vec<GraphDiagnostic>> {
    let mut builder = Builder {
        doc,
        index: GraphIndex::new(doc),
        states: Vec::new(),
        transitions: Vec::new(),
        top: Vec::new(),
        evaluators: Vec::new(),
        diagnostics: Vec::new(),
        native_sites: 0,
        task_names: BTreeSet::new(),
        evaluator_names: BTreeSet::new(),
        input_names: BTreeSet::new(),
        trigger_events: BTreeSet::new(),
        uses_move_to: false,
    };
    let root = doc
        .nodes
        .iter()
        .find(|n| n.node_type == node::ROOT)
        .map(|n| n.id.as_str().to_owned());
    match root {
        Some(root) => builder.visit_root(&root),
        None => builder.error(codes::ROOT_MISSING, "", "the tree has no root node"),
    }
    builder.finish()
}

struct Builder<'a> {
    doc: &'a GraphDocument,
    index: GraphIndex<'a>,
    states: Vec<StateDef>,
    transitions: Vec<TransitionDef>,
    top: Vec<usize>,
    evaluators: Vec<EvaluatorDef>,
    diagnostics: Vec<GraphDiagnostic>,
    native_sites: usize,
    task_names: BTreeSet<String>,
    evaluator_names: BTreeSet<String>,
    input_names: BTreeSet<String>,
    trigger_events: BTreeSet<String>,
    uses_move_to: bool,
}

fn params_of<'n>(doc_node: &'n engine_graph::GraphNode) -> Option<Params<'n>> {
    let def = kind::shared_kind().registry.get(&doc_node.node_type)?;
    Some(Params {
        values: def.effective_params(doc_node),
        id: doc_node.id.as_str(),
    })
}

fn numeric(ty: &PortType) -> bool {
    matches!(ty, PortType::Int | PortType::Float)
}

impl<'a> Builder<'a> {
    fn error(&mut self, code: &str, path: impl Into<String>, message: impl Into<String>) {
        self.diagnostics
            .push(GraphDiagnostic::new(code, path, message));
    }

    fn key_type(&self, key: &str) -> Option<PortType> {
        self.doc.variable(key).map(|v| v.ty.clone())
    }

    fn keep<T>(&mut self, result: Result<T, GraphDiagnostic>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(diagnostic) => {
                self.diagnostics.push(diagnostic);
                None
            }
        }
    }

    /// Resolves transition targets, checks sibling and parent targets and finds
    /// states no selection or transition can reach.
    fn finish(mut self) -> Result<StateTree, Vec<GraphDiagnostic>> {
        let by_id: BTreeMap<String, usize> = self
            .states
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.clone(), i))
            .collect();
        for slot in 0..self.transitions.len() {
            let (id, owner, target, state_ref) = {
                let t = &self.transitions[slot];
                (t.id.clone(), t.owner, t.target, t.state_ref.clone())
            };
            if let Some(name) = state_ref {
                match by_id.get(&name) {
                    Some(&state) => self.transitions[slot].target = Target::State(state),
                    None => self.error(
                        st_codes::TARGET_UNKNOWN,
                        format!("/nodes/{id}/params/state"),
                        format!("{name:?} is not a state of this tree"),
                    ),
                }
                continue;
            }
            match target {
                Target::Parent if self.states[owner].parent.is_none() => self.error(
                    st_codes::TARGET_INVALID,
                    format!("/nodes/{id}/params/target"),
                    "a top-level state has no parent to go to",
                ),
                Target::NextSibling => {
                    let siblings = match self.states[owner].parent {
                        Some(parent) => &self.states[parent].children,
                        None => &self.top,
                    };
                    let last = siblings.last() == Some(&owner);
                    if last {
                        self.error(
                            st_codes::TARGET_INVALID,
                            format!("/nodes/{id}/params/target"),
                            "the state has no later sibling to go to",
                        );
                    }
                }
                _ => {}
            }
        }
        let reachable = self.reachable();
        for (index, state) in self.states.iter().enumerate() {
            if !reachable[index] {
                self.diagnostics.push(GraphDiagnostic::new(
                    st_codes::UNREACHABLE,
                    format!("/nodes/{}", state.id),
                    "no selection or transition from a reachable state can enter this state",
                ));
            }
        }
        if !self.diagnostics.is_empty() {
            return Err(self.diagnostics);
        }
        Ok(StateTree {
            states: self.states,
            top: self.top,
            transitions: self.transitions,
            evaluators: self.evaluators,
            variables: self.doc.variables.clone(),
            trigger_events: self.trigger_events,
            native_sites: self.native_sites,
            task_names: self.task_names,
            evaluator_names: self.evaluator_names,
            input_names: self.input_names,
            uses_move_to: self.uses_move_to,
        })
    }

    /// States some selection or transition chain can enter. Top-level states are
    /// selectable at start; a reachable state selects its children unless it is
    /// `self`; transitions of reachable states reach their targets (with the
    /// target's ancestors, which are entered on the way).
    fn reachable(&self) -> Vec<bool> {
        let mut reached = vec![false; self.states.len()];
        let mut stack: Vec<usize> = Vec::new();
        let mark = |reached: &mut Vec<bool>, stack: &mut Vec<usize>, mut state: usize| loop {
            if !reached[state] {
                reached[state] = true;
                stack.push(state);
            }
            match self.states[state].parent {
                Some(parent) if !reached[parent] => state = parent,
                _ => break,
            }
        };
        for &state in &self.top {
            mark(&mut reached, &mut stack, state);
        }
        while let Some(state) = stack.pop() {
            let def = &self.states[state];
            if def.selection != Selection::SelfOnly {
                for &child in &def.children {
                    mark(&mut reached, &mut stack, child);
                }
            }
            for &slot in &def.transitions {
                match self.transitions[slot].target {
                    Target::State(target) => mark(&mut reached, &mut stack, target),
                    Target::Parent => {
                        if let Some(parent) = def.parent {
                            mark(&mut reached, &mut stack, parent);
                        }
                    }
                    Target::NextSibling => {
                        let siblings = match def.parent {
                            Some(parent) => &self.states[parent].children,
                            None => &self.top,
                        };
                        let from = siblings
                            .iter()
                            .position(|s| *s == state)
                            .map_or(0, |p| p + 1);
                        for &sibling in &siblings[from..] {
                            mark(&mut reached, &mut stack, sibling);
                        }
                    }
                    Target::Succeeded | Target::Failed => {}
                }
            }
        }
        reached
    }
}
