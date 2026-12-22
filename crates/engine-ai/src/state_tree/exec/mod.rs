//! The tick executor: runs one agent's [`StateTreeInstance`] over a shared tree.
//!
//! # Tick
//!
//! 1. Evaluators run in authoring order (a native evaluator's first run is its
//!    `start`) and write the blackboard.
//! 2. On the first tick the initial states are selected and entered. On later
//!    ticks the running tasks of the active states tick, top state first.
//! 3. Each active state latches its completion result (see below).
//! 4. Armed delayed transitions advance their timers by `dt`.
//! 5. Transitions are evaluated: candidates of all active states are ordered by
//!    priority (high first), then state depth (deep first), then authoring order;
//!    the first whose trigger fired, conditions hold, delay elapsed and target is
//!    selectable fires. Entering the new states may complete tasks at once, so
//!    evaluation repeats (without ticking tasks or evaluators again) up to
//!    [`MAX_TRANSITIONS_PER_TICK`] times.
//! 6. A completion that no transition could ever handle completes the tree.
//!
//! Nothing here reads a clock or an RNG that is not seeded by authored data:
//! equal inputs and `dt` sequences give equal outputs.
use super::{
    compile::{Completion, ComputeOp, Cond, StateDef, StateTree},
    host::StateTreeHost,
};
use crate::{
    behavior_tree::{Operator, Status},
    blackboard::{BbValue, Blackboard, BlackboardError},
    rng::SplitMix64,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

mod step;
mod transition;

/// Most entries kept in the transition log.
pub const MAX_LOG: usize = 64;
/// Most transitions one tick may fire (each fire can chain into the next).
pub const MAX_TRANSITIONS_PER_TICK: u32 = 8;
/// Most events an instance holds between two ticks; later ones are dropped.
pub const MAX_PENDING_EVENTS: usize = 32;
/// Tolerance when comparing accumulated seconds with authored durations.
const EPS: f64 = 1e-6;

/// What the tree is doing as a whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Created, no tick yet.
    Idle,
    /// The tree is ticking.
    Running,
    /// A transition or an unhandled completion ended the tree.
    Finished(Status),
    /// [`StateTreeInstance::stop`] ended the tree.
    Stopped,
}

/// What a log entry records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LogEvent {
    /// A state was entered.
    Entered,
    /// A state was exited.
    Exited,
    /// A transition fired.
    Transition,
    /// The tree finished with this status.
    Finished(Status),
}

#[derive(Clone, Copy, Debug)]
enum LogTarget {
    State(usize),
    /// The transition and the leaf state it entered.
    Transition(usize, Option<usize>),
    Tree,
}

#[derive(Clone, Copy, Debug)]
struct LogEntry {
    tick: u64,
    event: LogEvent,
    target: LogTarget,
}

/// One fired transition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TransitionRecord {
    /// Graph node id of the transition.
    pub transition: String,
    /// The state that owns the transition.
    pub from: String,
    /// The leaf state entered; absent when the transition completed the tree.
    pub to: Option<String>,
    /// Authored name of the trigger that fired.
    pub trigger: &'static str,
}

/// One state entered or exited, in the order it happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateChange {
    /// A state was entered.
    Entered(String),
    /// A state was exited.
    Exited(String),
}

/// What one tick did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    /// Set when the tree completed during this tick.
    pub finished: Option<Status>,
    /// Transitions fired, in order.
    pub transitions: Vec<TransitionRecord>,
    /// State ids exited this tick, in order (child before parent).
    pub exited: Vec<String>,
    /// State ids entered this tick, in order (parent before child).
    pub entered: Vec<String>,
    /// Every enter and exit of the tick in the order it happened.
    pub changes: Vec<StateChange>,
    /// Transition evaluation passes performed.
    pub passes: u32,
}

#[derive(Clone, Copy, Debug, Default)]
struct TaskRt {
    started: bool,
    done: Option<Status>,
    elapsed: f64,
}

#[derive(Clone, Debug, Default)]
struct StateRt {
    tasks: Vec<TaskRt>,
    result: Option<Status>,
}

#[derive(Clone, Debug)]
struct TransRt {
    armed: bool,
    elapsed: f64,
    delay: f64,
    rng: SplitMix64,
}

struct State {
    phase: Phase,
    blackboard: Blackboard,
    time: f64,
    ticks: u64,
    /// Active states from the top-level state down to the leaf.
    path: Vec<usize>,
    states: Vec<StateRt>,
    trans: Vec<TransRt>,
    evaluators_started: Vec<bool>,
    events: Vec<String>,
    dropped_events: u64,
    log: VecDeque<LogEntry>,
    last_finished: Option<Status>,
}

/// One agent's running state tree: active path, per-state runtime and blackboard.
#[must_use]
pub struct StateTreeInstance {
    tree: Arc<StateTree>,
    state: State,
}

/// A state's completion from its own tasks, if decided.
fn state_result(def: &StateDef, tasks: &[TaskRt]) -> Option<Status> {
    let mut considered = def
        .tasks
        .iter()
        .zip(tasks)
        .filter(|(task, _)| task.considered);
    match def.completion {
        Completion::Any => considered.find_map(|(_, rt)| rt.done),
        Completion::All => {
            let (mut any, mut all) = (false, true);
            for (_, rt) in considered {
                any = true;
                match rt.done {
                    Some(Status::Failure) => return Some(Status::Failure),
                    Some(_) => {}
                    None => all = false,
                }
            }
            (any && all).then_some(Status::Success)
        }
    }
}

fn evaluate(condition: &Cond, blackboard: &Blackboard) -> bool {
    let current = blackboard.get(&condition.key);
    match condition.op {
        Operator::IsSet => current.is_some(),
        Operator::IsNotSet => current.is_none(),
        op => {
            let (Some(left), Some(right)) = (current, condition.value.as_ref()) else {
                return false;
            };
            match op {
                Operator::Eq => left.loosely_equals(right),
                Operator::Ne => !left.loosely_equals(right),
                Operator::Lt => left.partial_compare(right) == Some(Ordering::Less),
                Operator::Le => matches!(
                    left.partial_compare(right),
                    Some(Ordering::Less | Ordering::Equal)
                ),
                Operator::Gt => left.partial_compare(right) == Some(Ordering::Greater),
                _ => matches!(
                    left.partial_compare(right),
                    Some(Ordering::Greater | Ordering::Equal)
                ),
            }
        }
    }
}

fn as_f64(value: &BbValue) -> Option<f64> {
    match value {
        BbValue::Int(v) => Some(*v as f64),
        BbValue::Float(v) => Some(*v),
        _ => None,
    }
}

/// Result of a compute evaluator; `None` (clearing the key) for unset or
/// mistyped operands and for non-finite results.
fn compute(
    op: ComputeOp,
    a: Option<&BbValue>,
    b: Option<&BbValue>,
    int_out: bool,
) -> Option<BbValue> {
    let a = a?;
    match op {
        ComputeOp::Not => match a {
            BbValue::Bool(v) => Some(BbValue::Bool(!v)),
            _ => None,
        },
        ComputeOp::And | ComputeOp::Or => match (a, b?) {
            (BbValue::Bool(x), BbValue::Bool(y)) => Some(BbValue::Bool(if op == ComputeOp::And {
                *x && *y
            } else {
                *x || *y
            })),
            _ => None,
        },
        ComputeOp::Distance => match (a, b?) {
            (BbValue::Vec3(x), BbValue::Vec3(y)) => {
                let square = |i: usize| {
                    let d = f64::from(x[i]) - f64::from(y[i]);
                    d * d
                };
                Some(BbValue::Float((square(0) + square(1) + square(2)).sqrt()))
            }
            _ => None,
        },
        ComputeOp::Add | ComputeOp::Sub | ComputeOp::Mul | ComputeOp::Min | ComputeOp::Max => {
            let b = b?;
            if int_out {
                let (BbValue::Int(x), BbValue::Int(y)) = (a, b) else {
                    return None;
                };
                return Some(BbValue::Int(match op {
                    ComputeOp::Add => x.saturating_add(*y),
                    ComputeOp::Sub => x.saturating_sub(*y),
                    ComputeOp::Mul => x.saturating_mul(*y),
                    ComputeOp::Min => *x.min(y),
                    _ => *x.max(y),
                }));
            }
            let (x, y) = (as_f64(a)?, as_f64(b)?);
            let value = match op {
                ComputeOp::Add => x + y,
                ComputeOp::Sub => x - y,
                ComputeOp::Mul => x * y,
                ComputeOp::Min => x.min(y),
                _ => x.max(y),
            };
            value.is_finite().then_some(BbValue::Float(value))
        }
    }
}

impl StateTreeInstance {
    /// Creates an agent over `tree`. `overrides` set initial blackboard values by
    /// key; `seed` is mixed into every transition's delay variance stream.
    ///
    /// # Errors
    /// An override naming an undeclared key or holding the wrong type.
    pub fn new(
        tree: Arc<StateTree>,
        overrides: &BTreeMap<String, Value>,
        seed: u64,
    ) -> Result<Self, BlackboardError> {
        let mut blackboard = Blackboard::from_variables(tree.variables())?;
        for (key, value) in overrides {
            blackboard.set_json(key, value)?;
        }
        blackboard.take_changes();
        let states = tree
            .states
            .iter()
            .map(|s| StateRt {
                tasks: vec![TaskRt::default(); s.tasks.len()],
                result: None,
            })
            .collect();
        let trans = tree
            .transitions
            .iter()
            .enumerate()
            .map(|(index, t)| TransRt {
                armed: false,
                elapsed: 0.0,
                delay: t.delay,
                rng: SplitMix64::derive(seed, index as u64),
            })
            .collect();
        let evaluators_started = vec![false; tree.evaluators.len()];
        Ok(Self {
            tree,
            state: State {
                phase: Phase::Idle,
                blackboard,
                time: 0.0,
                ticks: 0,
                path: Vec::new(),
                states,
                trans,
                evaluators_started,
                events: Vec::new(),
                dropped_events: 0,
                log: VecDeque::new(),
                last_finished: None,
            },
        })
    }

    /// The shared compiled tree this instance runs.
    pub fn tree(&self) -> &Arc<StateTree> {
        &self.tree
    }
    /// The agent's blackboard.
    pub fn blackboard(&self) -> &Blackboard {
        &self.state.blackboard
    }
    /// Writes made here are visible to the next tick's transitions.
    pub fn blackboard_mut(&mut self) -> &mut Blackboard {
        &mut self.state.blackboard
    }
    /// Number of ticks run so far.
    pub fn ticks(&self) -> u64 {
        self.state.ticks
    }
    /// What the tree is doing.
    pub fn phase(&self) -> Phase {
        self.state.phase
    }
    /// How the tree ended, once it has.
    pub fn last_finished(&self) -> Option<Status> {
        self.state.last_finished
    }
    /// Events dropped because the pending queue was full.
    pub fn dropped_events(&self) -> u64 {
        self.state.dropped_events
    }

    /// Queues a named event for the next tick's `on_event` transitions. Events no
    /// transition listens for are ignored. Returns whether it was queued.
    pub fn send_event(&mut self, name: &str) -> bool {
        if !self.tree.trigger_events.contains(name) {
            return false;
        }
        if self.state.events.len() >= MAX_PENDING_EVENTS {
            self.state.dropped_events += 1;
            return false;
        }
        self.state.events.push(name.to_owned());
        true
    }

    /// Advances the tree by `dt` seconds. A finished or stopped tree does nothing.
    pub fn tick(&mut self, dt: f32, host: &mut dyn StateTreeHost) -> TickReport {
        let tree = Arc::clone(&self.tree);
        let mut exec = Exec {
            tree: &tree,
            st: &mut self.state,
            host,
            dt,
            report: TickReport::default(),
        };
        if matches!(exec.st.phase, Phase::Finished(_) | Phase::Stopped) {
            exec.st.events.clear();
            return exec.report;
        }
        exec.st.ticks += 1;
        exec.st.time += f64::from(dt);
        exec.st.blackboard.take_changes();
        exec.run_evaluators();
        if exec.st.phase == Phase::Idle {
            exec.begin();
        } else {
            exec.tick_tasks();
        }
        exec.latch_results();
        exec.advance_timers();
        exec.transitions();
        exec.st.events.clear();
        exec.report
    }

    /// Exits every active state (child before parent), stops native evaluators and
    /// ends the tree without a result (agent disabled or removed). Returns the
    /// exited state ids.
    pub fn stop(&mut self, host: &mut dyn StateTreeHost) -> Vec<String> {
        let tree = Arc::clone(&self.tree);
        let mut exec = Exec {
            tree: &tree,
            st: &mut self.state,
            host,
            dt: 0.0,
            report: TickReport::default(),
        };
        if matches!(exec.st.phase, Phase::Idle | Phase::Running) {
            exec.exit_from(0);
            exec.stop_evaluators();
            exec.st.phase = Phase::Stopped;
        }
        exec.report.exited
    }

    /// State ids from the top-level state down to the active leaf.
    pub fn active_path(&self) -> Vec<String> {
        self.state
            .path
            .iter()
            .map(|&s| self.tree.states[s].id.clone())
            .collect()
    }

    fn record(&self, entry: &LogEntry) -> LogRecord {
        let tree = &*self.tree;
        let (id, to) = match entry.target {
            LogTarget::State(s) => (tree.states[s].id.clone(), None),
            LogTarget::Transition(t, to) => (
                tree.transitions[t].id.clone(),
                to.map(|s| tree.states[s].id.clone()),
            ),
            LogTarget::Tree => (String::new(), None),
        };
        LogRecord {
            tick: entry.tick,
            event: entry.event,
            id,
            to,
        }
    }

    /// The last `max` fired transitions, oldest first (a view of the bounded log,
    /// so older ones may have been evicted).
    pub fn recent_transitions(&self, max: usize) -> Vec<LogRecord> {
        let mut recent: Vec<LogRecord> = self
            .state
            .log
            .iter()
            .rev()
            .filter(|e| e.event == LogEvent::Transition)
            .take(max)
            .map(|e| self.record(e))
            .collect();
        recent.reverse();
        recent
    }

    /// Bounded debug view: phase, active path, per-state results and the recent
    /// transition log.
    pub fn debug(&self) -> StateTreeDebug {
        let tree = &*self.tree;
        let states = tree
            .states
            .iter()
            .zip(&self.state.states)
            .enumerate()
            .map(|(index, (def, rt))| StateDebug {
                id: def.id.clone(),
                active: self.state.path.contains(&index),
                result: rt.result,
            })
            .collect();
        let log = self.state.log.iter().map(|e| self.record(e)).collect();
        StateTreeDebug {
            ticks: self.state.ticks,
            time: self.state.time,
            phase: self.state.phase,
            active_path: self.active_path(),
            states,
            log,
        }
    }
}

/// Last known state of one state node.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StateDebug {
    /// Graph node id of the state.
    pub id: String,
    /// Whether the state is on the active path.
    pub active: bool,
    /// The completion latched by the state's own tasks while active.
    pub result: Option<Status>,
}

/// One entry of the bounded transition log.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LogRecord {
    /// Tick number the entry was made on.
    pub tick: u64,
    /// What happened.
    pub event: LogEvent,
    /// State id for enter/exit, transition id for transitions, empty for the tree.
    pub id: String,
    /// For transitions: the leaf state entered (absent when the tree completed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// The bounded debug view of an agent.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StateTreeDebug {
    /// Number of ticks run so far.
    pub ticks: u64,
    /// Accumulated tree time in seconds.
    pub time: f64,
    /// What the tree is doing.
    pub phase: Phase,
    /// State ids from the top-level state to the leaf.
    pub active_path: Vec<String>,
    /// Every state in depth-first order.
    pub states: Vec<StateDebug>,
    /// The last [`MAX_LOG`] entries, oldest first.
    pub log: Vec<LogRecord>,
}

/// A transition's effect, resolved against the current blackboard.
enum Plan {
    /// Keep `retained` leading states of the path, exit the rest, enter `enter`.
    Goto {
        retained: usize,
        enter: Vec<usize>,
    },
    Finish(Status),
}

struct Exec<'a> {
    tree: &'a StateTree,
    st: &'a mut State,
    host: &'a mut dyn StateTreeHost,
    dt: f32,
    report: TickReport,
}

fn done_of(status: Status) -> Option<Status> {
    (status != Status::Running).then_some(status)
}
