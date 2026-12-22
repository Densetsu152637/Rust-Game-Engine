//! The conversation runtime: lines, offered choices and host side effects.
use super::{Compare, Condition, Dialogue, MAX_STEPS, Step};
use crate::quest::QuestState;
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

/// What a conversation needs from the game.
pub trait DialogueHost {
    /// State of a quest of the conversation owner.
    fn quest_state(&mut self, quest: &str) -> QuestState;
    /// Whether the owner holds `count` of `item`.
    fn has_item(&mut self, item: &str, count: u32) -> bool;
    /// Raises an engine event for an `emit_event` node.
    fn emit_event(&mut self, name: &str, payload: &Value);
    /// Starts a quest for a `start_quest` node.
    fn start_quest(&mut self, quest: &str);
    /// Gives items for a `give_item` node.
    fn give_item(&mut self, item: &str, count: u32);
}

/// An option as offered.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OfferedOption {
    /// Index to pass to [`Conversation::select`].
    pub index: usize,
    /// Localisation key.
    pub text: String,
}

/// What a conversation presents next.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Output {
    /// A line to show; continue with [`Conversation::advance`].
    Line {
        /// Speaker id.
        speaker: String,
        /// Localisation key.
        text: String,
        /// Id of the graph node.
        node: String,
    },
    /// Choices to offer; continue with [`Conversation::select`].
    Choices {
        /// Localisation key shown with the choices.
        prompt: Option<String>,
        /// Options whose conditions hold, in edge order.
        options: Vec<OfferedOption>,
        /// Id of the graph node.
        node: String,
    },
    /// The conversation is over.
    Ended {
        /// The `end` node's reason, or `end`, `no_choices` or `loop`.
        reason: String,
    },
}

/// Why a call was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DialogueError {
    /// The conversation waits for something else (or is over).
    WrongState,
    /// The index was not offered.
    BadChoice,
}

impl DialogueError {
    /// Stable code for events and diagnostics.
    pub fn code(self) -> &'static str {
        match self {
            Self::WrongState => "dialogue.wrong_state",
            Self::BadChoice => "dialogue.bad_choice",
        }
    }
}

impl std::fmt::Display for DialogueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for DialogueError {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Wait {
    /// Not started.
    Idle,
    /// A line was shown; continue at the node.
    Line(usize),
    /// Choices were offered: option step indices in offering order.
    Choice(Vec<usize>),
    Over,
}

/// One running conversation.
///
/// ```
/// use engine_gameplay::dialogue::{self, Conversation, DialogueHost, Output};
/// use engine_gameplay::quest::QuestState;
/// use engine_graph::GraphDocument;
/// use std::sync::Arc;
///
/// struct Host;
/// impl DialogueHost for Host {
///     fn quest_state(&mut self, _: &str) -> QuestState {
///         QuestState::Inactive
///     }
///     fn has_item(&mut self, _: &str, _: u32) -> bool {
///         false
///     }
///     fn emit_event(&mut self, _: &str, _: &serde_json::Value) {}
///     fn start_quest(&mut self, _: &str) {}
///     fn give_item(&mut self, _: &str, _: u32) {}
/// }
///
/// let document = GraphDocument::from_value(serde_json::json!({
///     "version": 1,
///     "kind": "dialogue",
///     "nodes": [
///         {"id": "start", "node_type": "start"},
///         {"id": "bye", "node_type": "end", "params": {"reason": "goodbye"}}
///     ],
///     "edges": [{"from": {"node": "start", "port": "next"}, "to": {"node": "bye", "port": "parent"}}]
/// }))
/// .map_err(|d| format!("{d:?}"))?;
/// let dialogue = dialogue::compile(&document).map_err(|d| format!("{d:?}"))?;
/// let mut talk = Conversation::new(Arc::new(dialogue));
/// let output = talk.begin(&mut Host)?;
/// assert!(matches!(output, Output::Ended { reason } if reason == "goodbye"));
/// assert!(talk.is_over());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug)]
pub struct Conversation {
    dialogue: Arc<Dialogue>,
    variables: BTreeMap<String, Value>,
    wait: Wait,
}

impl Conversation {
    /// A conversation not yet begun, with the variables' default values.
    #[must_use]
    pub fn new(dialogue: Arc<Dialogue>) -> Self {
        let variables = dialogue
            .variables
            .iter()
            .filter_map(|(k, (_, d))| d.clone().map(|d| (k.clone(), d)))
            .collect();
        Self {
            dialogue,
            variables,
            wait: Wait::Idle,
        }
    }
    /// Whether the conversation has ended.
    pub fn is_over(&self) -> bool {
        self.wait == Wait::Over
    }
    /// Current variable values.
    pub fn variables(&self) -> &BTreeMap<String, Value> {
        &self.variables
    }
    /// The current wait as text: `idle`, `line`, `choice` or `over`.
    pub fn waiting_for(&self) -> &'static str {
        match self.wait {
            Wait::Idle => "idle",
            Wait::Line(_) => "line",
            Wait::Choice(_) => "choice",
            Wait::Over => "over",
        }
    }

    /// Starts a new conversation (only valid before the first output).
    ///
    /// # Errors
    /// [`DialogueError::WrongState`] when already started.
    pub fn begin(&mut self, host: &mut dyn DialogueHost) -> Result<Output, DialogueError> {
        if self.wait != Wait::Idle {
            return Err(DialogueError::WrongState);
        }
        Ok(self.run(self.dialogue.first, host))
    }

    /// Continues after a line.
    ///
    /// # Errors
    /// [`DialogueError::WrongState`] unless a line is showing.
    pub fn advance(&mut self, host: &mut dyn DialogueHost) -> Result<Output, DialogueError> {
        match self.wait {
            Wait::Line(next) => Ok(self.run(next, host)),
            _ => Err(DialogueError::WrongState),
        }
    }

    /// Picks an offered option by its `index`.
    ///
    /// # Errors
    /// [`DialogueError::WrongState`] unless choices are offered, or
    /// [`DialogueError::BadChoice`] for an index that was not offered.
    pub fn select(
        &mut self,
        index: usize,
        host: &mut dyn DialogueHost,
    ) -> Result<Output, DialogueError> {
        let Wait::Choice(offered) = &self.wait else {
            return Err(DialogueError::WrongState);
        };
        let step = *offered.get(index).ok_or(DialogueError::BadChoice)?;
        let Step::Option { next, .. } = self.dialogue.steps[step] else {
            return Err(DialogueError::BadChoice);
        };
        Ok(self.run(next, host))
    }

    fn holds(&self, condition: &Condition, host: &mut dyn DialogueHost) -> bool {
        match condition {
            Condition::Quest { quest, state } => {
                host.quest_state(quest) == QuestState::from(*state)
            }
            Condition::Item { item, count } => host.has_item(item, *count),
            Condition::Variable {
                key,
                operator,
                value,
            } => {
                let current = self.variables.get(key);
                match operator {
                    Compare::IsSet => current.is_some(),
                    Compare::IsNotSet => current.is_none(),
                    op => {
                        let (Some(left), Some(right)) = (current, value.as_ref()) else {
                            return false;
                        };
                        match (left.as_f64(), right.as_f64()) {
                            (Some(a), Some(b)) => match op {
                                Compare::Eq => a == b,
                                Compare::Ne => a != b,
                                Compare::Lt => a < b,
                                Compare::Le => a <= b,
                                Compare::Gt => a > b,
                                _ => a >= b,
                            },
                            _ => match op {
                                Compare::Eq => left == right,
                                Compare::Ne => left != right,
                                _ => false,
                            },
                        }
                    }
                }
            }
        }
    }

    fn run(&mut self, mut at: usize, host: &mut dyn DialogueHost) -> Output {
        let dialogue = Arc::clone(&self.dialogue);
        for _ in 0..MAX_STEPS {
            match &dialogue.steps[at] {
                Step::Line {
                    speaker,
                    text,
                    next,
                } => {
                    self.wait = Wait::Line(*next);
                    return Output::Line {
                        speaker: speaker.clone(),
                        text: text.clone(),
                        node: dialogue.ids[at].clone(),
                    };
                }
                Step::Choice { prompt, options } => {
                    let mut offered = Vec::new();
                    let mut views = Vec::new();
                    for &option in options {
                        let Step::Option {
                            text, conditions, ..
                        } = &dialogue.steps[option]
                        else {
                            continue;
                        };
                        if conditions.iter().all(|c| self.holds(c, host)) {
                            views.push(OfferedOption {
                                index: offered.len(),
                                text: text.clone(),
                            });
                            offered.push(option);
                        }
                    }
                    if offered.is_empty() {
                        self.wait = Wait::Over;
                        return Output::Ended {
                            reason: "no_choices".into(),
                        };
                    }
                    self.wait = Wait::Choice(offered);
                    return Output::Choices {
                        prompt: prompt.clone(),
                        options: views,
                        node: dialogue.ids[at].clone(),
                    };
                }
                Step::SetVariable { key, value, next } => {
                    self.variables.insert(key.clone(), value.clone());
                    at = *next;
                }
                Step::Emit {
                    event,
                    payload,
                    next,
                } => {
                    host.emit_event(event, payload);
                    at = *next;
                }
                Step::StartQuest { quest, next } => {
                    host.start_quest(quest);
                    at = *next;
                }
                Step::GiveItem { item, count, next } => {
                    host.give_item(item, *count);
                    at = *next;
                }
                Step::Jump(target) => at = *target,
                Step::Option { next, .. } => at = *next,
                Step::End(reason) => {
                    self.wait = Wait::Over;
                    return Output::Ended {
                        reason: if reason.is_empty() {
                            "end".into()
                        } else {
                            reason.clone()
                        },
                    };
                }
            }
        }
        self.wait = Wait::Over;
        Output::Ended {
            reason: "loop".into(),
        }
    }
}
