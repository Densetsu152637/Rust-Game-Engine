//! Dialogue: the `dialogue` graph kind, its compiler and a conversation runtime.
//!
//! Nodes: `start` (root), `line` (speaker, text key), `choice` with `option` children
//! (text key, conditions), `set_variable`, `emit_event`, `start_quest`, `give_item`,
//! `jump` (to another node by id, so graphs stay acyclic) and `end`. Flow goes through
//! `next` ports; every `next` must be connected. Text is a localisation **key**, never
//! literal prose. Conditions test dialogue variables, quest states and inventory contents.
//!
//! A [`Conversation`] runs until the next line (waits for [`advance`](Conversation::advance)),
//! the next set of offered choices (waits for [`select`](Conversation::select)) or the
//! end; side effects go through the [`DialogueHost`]. Offered choices are the options
//! whose conditions hold, in edge order, so a conversation is deterministic.
mod build;
mod conversation;
mod registry;

pub use conversation::{Conversation, DialogueError, DialogueHost, OfferedOption, Output};

use crate::quest::QuestState;
use build::{build, check_document};
use engine_graph::{
    GraphDiagnostic, GraphDocument, GraphKind, GraphLimits, PortType, Strictness, validate,
};
use registry::registry;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

/// Name of the graph kind in `GraphDocument::kind`.
pub const KIND: &str = "dialogue";
/// Most nodes one dialogue may have.
pub const MAX_NODES: usize = 512;
/// Most options one choice may offer.
pub const MAX_OPTIONS: usize = 16;
/// Most nodes one `advance` or `select` may execute (a loop of jumps ends the dialogue).
pub const MAX_STEPS: usize = 256;

/// Node type names.
pub mod node {
    /// Root of the graph.
    pub const START: &str = "start";
    /// A spoken line.
    pub const LINE: &str = "line";
    /// A choice between options.
    pub const CHOICE: &str = "choice";
    /// One option of a choice.
    pub const OPTION: &str = "option";
    /// Writes a dialogue variable.
    pub const SET_VARIABLE: &str = "set_variable";
    /// Emits an engine event.
    pub const EMIT_EVENT: &str = "emit_event";
    /// Starts a quest.
    pub const START_QUEST: &str = "start_quest";
    /// Gives items.
    pub const GIVE_ITEM: &str = "give_item";
    /// Continues at another node.
    pub const JUMP: &str = "jump";
    /// Ends the conversation.
    pub const END: &str = "end";
}

/// Diagnostic codes added by the dialogue compiler.
pub mod dlg_codes {
    /// A choice has no option.
    pub const CHOICE_EMPTY: &str = "dlg.choice.empty";
    /// A choice has more than [`MAX_OPTIONS`](super::MAX_OPTIONS) options.
    pub const CHOICE_LIMIT: &str = "dlg.choice.options";
    /// A jump names a node it cannot continue at.
    pub const JUMP_TARGET: &str = "dlg.jump.target";
    /// An option condition is malformed.
    pub const CONDITION: &str = "dlg.condition.invalid";
    /// A written value does not fit its variable.
    pub const VALUE_TYPE: &str = "dlg.value.type";
    /// An event name is empty, too long or has control characters.
    pub const EVENT_NAME: &str = "dlg.event.name";
    /// An event payload is not an object.
    pub const EVENT_PAYLOAD: &str = "dlg.event.payload";
    /// A localisation key is empty, too long or has control characters.
    pub const TEXT: &str = "dlg.text.invalid";
    /// Every code above.
    pub const ALL: &[&str] = &[
        CHOICE_EMPTY,
        CHOICE_LIMIT,
        JUMP_TARGET,
        CONDITION,
        VALUE_TYPE,
        EVENT_NAME,
        EVENT_PAYLOAD,
        TEXT,
    ];
}

/// Comparison of a variable condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Compare {
    /// The variable has a value.
    IsSet,
    /// The variable has no value.
    IsNotSet,
    /// Equal to the operand.
    Eq,
    /// Different from the operand.
    Ne,
    /// Less than the operand.
    Lt,
    /// Less than or equal to the operand.
    Le,
    /// Greater than the operand.
    Gt,
    /// Greater than or equal to the operand.
    Ge,
}

fn one() -> u32 {
    1
}
fn is_set() -> Compare {
    Compare::IsSet
}

/// A condition on an option.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Condition {
    /// A dialogue variable compared with `value`.
    Variable {
        /// Variable name.
        key: String,
        /// Comparison; `is_set` when omitted.
        #[serde(default = "is_set")]
        operator: Compare,
        /// Operand of the comparison.
        #[serde(default)]
        value: Option<Value>,
    },
    /// The conversation owner's quest is in `state`.
    Quest {
        /// Quest id.
        quest: String,
        /// Required state.
        state: QuestStateName,
    },
    /// The conversation owner's inventory holds `count` of `item`.
    Item {
        /// Item id.
        item: String,
        /// Units needed; 1 when omitted.
        #[serde(default = "one")]
        count: u32,
    },
}

/// [`QuestState`] as written in a condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestStateName {
    /// Never started, or abandoned.
    Inactive,
    /// In progress.
    Active,
    /// Finished successfully.
    Completed,
    /// Failed.
    Failed,
}

impl From<QuestStateName> for QuestState {
    fn from(name: QuestStateName) -> Self {
        match name {
            QuestStateName::Inactive => Self::Inactive,
            QuestStateName::Active => Self::Active,
            QuestStateName::Completed => Self::Completed,
            QuestStateName::Failed => Self::Failed,
        }
    }
}

fn build_kind() -> GraphKind {
    GraphKind::new(
        KIND,
        "Dialogue: lines, conditional choices and side effects over typed variables.",
        registry(),
    )
    .single_root()
    .variable_types(&[
        PortType::Bool,
        PortType::Int,
        PortType::Float,
        PortType::String,
    ])
    .limits(GraphLimits {
        max_nodes: MAX_NODES,
        max_edges: 4 * MAX_NODES,
        max_variables: 64,
    })
    .check(check_document)
}

/// The dialogue graph kind.
pub fn kind() -> GraphKind {
    shared_kind().clone()
}

/// The dialogue graph kind, built once.
pub fn shared_kind() -> &'static GraphKind {
    static CELL: OnceLock<GraphKind> = OnceLock::new();
    CELL.get_or_init(build_kind)
}

#[derive(Clone, Debug)]
pub(crate) enum Step {
    Line {
        speaker: String,
        text: String,
        next: usize,
    },
    Choice {
        prompt: Option<String>,
        options: Vec<usize>,
    },
    Option {
        text: String,
        conditions: Vec<Condition>,
        next: usize,
    },
    SetVariable {
        key: String,
        value: Value,
        next: usize,
    },
    Emit {
        event: String,
        payload: Value,
        next: usize,
    },
    StartQuest {
        quest: String,
        next: usize,
    },
    GiveItem {
        item: String,
        count: u32,
        next: usize,
    },
    Jump(usize),
    End(String),
}

/// A compiled dialogue.
#[derive(Clone, Debug)]
pub struct Dialogue {
    steps: Vec<Step>,
    ids: Vec<String>,
    first: usize,
    variables: BTreeMap<String, (PortType, Option<Value>)>,
    quests: BTreeSet<String>,
    items: BTreeSet<String>,
}

impl Dialogue {
    /// Number of compiled steps.
    pub fn node_count(&self) -> usize {
        self.steps.len()
    }
    /// Quest ids the dialogue starts or tests.
    pub fn quests(&self) -> &BTreeSet<String> {
        &self.quests
    }
    /// Item ids the dialogue gives or tests.
    pub fn items(&self) -> &BTreeSet<String> {
        &self.items
    }
    /// Names of the declared variables, in order.
    pub fn variable_names(&self) -> impl Iterator<Item = &str> {
        self.variables.keys().map(String::as_str)
    }
}

/// Validates `document` completely, then compiles it.
///
/// # Errors
/// Every graph and dialogue diagnostic.
pub fn compile(document: &GraphDocument) -> Result<Dialogue, Vec<GraphDiagnostic>> {
    let diagnostics = validate(document, shared_kind(), Strictness::Complete);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    build(document)
}
