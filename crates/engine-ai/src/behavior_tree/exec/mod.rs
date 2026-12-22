//! The tick executor: runs one agent's [`TreeInstance`] over a shared tree.
//!
//! Execution is a resumable depth-first walk. Every tick the walk restarts at the
//! root and descends through the nodes marked active, so a running branch keeps
//! its place without a stored call stack. Nothing here reads a clock or an RNG
//! that is not seeded by authored data: equal inputs and `dt` sequences give equal
//! outputs.
use super::{
    compile::{BehaviorTree, Condition, NodeKind, Operator},
    host::{Host, Status},
};
use crate::{
    blackboard::{Blackboard, BlackboardError},
    rng::SplitMix64,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

mod nodes;
mod step;

/// Most entries kept in the transition/abort log.
pub const MAX_LOG: usize = 64;
/// Most traversals one tick performs while observer aborts keep firing.
pub const MAX_PASSES: u32 = 4;
/// Tolerance when comparing accumulated seconds with authored durations.
const EPS: f64 = 1e-6;

/// Why a running branch was interrupted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AbortReason {
    /// A condition with `self` aborts turned false.
    ObserverSelf,
    /// A higher priority condition turned true.
    ObserverLowerPriority,
    /// A time limit expired.
    TimeLimit,
    /// A parallel node decided while this child was still running.
    ParallelPolicy,
    /// An ancestor was aborted.
    ParentAborted,
    /// The whole tree was stopped (agent disabled or removed).
    TreeStopped,
}

impl AbortReason {
    /// The snake_case name, as serialized.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ObserverSelf => "observer_self",
            Self::ObserverLowerPriority => "observer_lower_priority",
            Self::TimeLimit => "time_limit",
            Self::ParallelPolicy => "parallel_policy",
            Self::ParentAborted => "parent_aborted",
            Self::TreeStopped => "tree_stopped",
        }
    }
}

/// An interruption worth telling the game about (descendants of an aborted
/// branch are not listed separately).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbortRecord {
    /// Graph node id of the aborted branch's top node.
    pub node: String,
    /// Why the branch was interrupted.
    pub reason: AbortReason,
    /// The blackboard key that triggered an observer abort.
    pub key: Option<String>,
}

/// What one tick did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    /// Set when the root completed during this tick; it restarts next tick.
    pub finished: Option<Status>,
    /// Traversals performed (more than one only after observer aborts).
    pub passes: u32,
    /// Branches interrupted during this tick, in order.
    pub aborts: Vec<AbortRecord>,
}

/// What a log entry records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LogEvent {
    /// The node started.
    Started,
    /// The node completed with this status.
    Finished(Status),
    /// The node was interrupted.
    Aborted(AbortReason),
}

#[derive(Clone, Copy, Debug)]
struct LogEntry {
    tick: u64,
    node: usize,
    kind: LogEvent,
}

#[derive(Clone, Debug, Default)]
struct ServiceState {
    started: bool,
    elapsed: f64,
    last_tick: u64,
}

#[derive(Clone, Debug)]
struct NodeState {
    active: bool,
    last: Option<Status>,
    /// Per-activation flag: condition passed, cooldown checked, native/move started.
    started: bool,
    cursor: usize,
    order: Vec<usize>,
    results: Vec<Option<Status>>,
    counter: u32,
    elapsed: f64,
    /// A decorator may not restart its child before this tick.
    defer_until: u64,
    ticked: u64,
    locked_until: f64,
    /// Latest evaluation of an observer condition, to detect flips.
    condition: bool,
    abort_flag: bool,
    rng: SplitMix64,
    services: Vec<ServiceState>,
}

struct State {
    nodes: Vec<NodeState>,
    blackboard: Blackboard,
    time: f64,
    ticks: u64,
    log: VecDeque<LogEntry>,
    last_finished: Option<Status>,
}

/// One agent's running tree: per-node state plus its blackboard.
#[must_use]
pub struct TreeInstance {
    tree: Arc<BehaviorTree>,
    state: State,
}

fn evaluate(condition: &Condition, blackboard: &Blackboard) -> bool {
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

impl TreeInstance {
    /// Creates an agent over `tree`. `overrides` set initial blackboard values by
    /// key; `seed` is mixed into every random selector so agents differ.
    ///
    /// # Errors
    /// An override naming an undeclared key or holding the wrong type.
    pub fn new(
        tree: Arc<BehaviorTree>,
        overrides: &BTreeMap<String, Value>,
        seed: u64,
    ) -> Result<Self, BlackboardError> {
        let mut blackboard = Blackboard::from_variables(tree.variables())?;
        for (key, value) in overrides {
            blackboard.set_json(key, value)?;
        }
        blackboard.take_changes();
        let nodes = tree
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                let authored = match node.kind {
                    NodeKind::RandomSelector { seed } => seed,
                    _ => 0,
                };
                let condition = match &node.kind {
                    NodeKind::Condition(c) => evaluate(c, &blackboard),
                    _ => false,
                };
                NodeState {
                    active: false,
                    last: None,
                    started: false,
                    cursor: 0,
                    order: Vec::new(),
                    results: Vec::new(),
                    counter: 0,
                    elapsed: 0.0,
                    defer_until: 0,
                    ticked: 0,
                    locked_until: 0.0,
                    condition,
                    abort_flag: false,
                    rng: SplitMix64::derive(authored ^ seed, index as u64),
                    services: vec![ServiceState::default(); node.services.len()],
                }
            })
            .collect();
        Ok(Self {
            tree,
            state: State {
                nodes,
                blackboard,
                time: 0.0,
                ticks: 0,
                log: VecDeque::new(),
                last_finished: None,
            },
        })
    }

    /// The shared compiled tree this instance runs.
    pub fn tree(&self) -> &Arc<BehaviorTree> {
        &self.tree
    }
    /// The agent's blackboard.
    pub fn blackboard(&self) -> &Blackboard {
        &self.state.blackboard
    }
    /// Writes made here notify observers on the next [`tick`](Self::tick).
    pub fn blackboard_mut(&mut self) -> &mut Blackboard {
        &mut self.state.blackboard
    }
    /// Number of ticks run so far.
    pub fn ticks(&self) -> u64 {
        self.state.ticks
    }
    /// Outcome of the most recent complete run of the root.
    pub fn last_finished(&self) -> Option<Status> {
        self.state.last_finished
    }

    /// Advances the tree by `dt` seconds.
    ///
    /// Pending blackboard changes are first checked against observer conditions.
    /// After the walk, changes made during it are checked too; if they aborted
    /// something the walk repeats (with `dt` 0) so a preemption lands in the tick
    /// that caused it, at most [`MAX_PASSES`] times.
    pub fn tick(&mut self, dt: f32, host: &mut dyn Host) -> TickReport {
        let tree = Arc::clone(&self.tree);
        self.state.ticks += 1;
        self.state.time += f64::from(dt);
        let mut exec = Exec {
            tree: &tree,
            st: &mut self.state,
            host,
            dt,
            aborts: Vec::new(),
        };
        let mut report = TickReport::default();
        exec.process_observers();
        for pass in 0..MAX_PASSES {
            exec.dt = if pass == 0 { dt } else { 0.0 };
            report.passes += 1;
            let status = exec.exec(0);
            if status != Status::Running {
                report.finished = Some(status);
                exec.st.last_finished = Some(status);
            }
            if !exec.st.blackboard.has_changes() || exec.process_observers() == 0 {
                break;
            }
        }
        report.aborts = exec.aborts;
        report
    }

    /// Aborts everything that is running (agent disabled or removed).
    pub fn stop(&mut self, host: &mut dyn Host) -> Vec<AbortRecord> {
        let tree = Arc::clone(&self.tree);
        let mut exec = Exec {
            tree: &tree,
            st: &mut self.state,
            host,
            dt: 0.0,
            aborts: Vec::new(),
        };
        exec.abort_subtree(0, AbortReason::TreeStopped, None);
        exec.aborts
    }

    /// Node ids from the root down to the deepest running node; the first running
    /// child is followed where a parallel node has several. Cheap enough to call
    /// every frame.
    pub fn active_path(&self) -> Vec<String> {
        let tree = &*self.tree;
        let mut path = Vec::new();
        let mut current = 0usize;
        while self.state.nodes[current].active && path.len() <= super::kind::MAX_DEPTH {
            path.push(tree.nodes[current].id.clone());
            match tree.nodes[current]
                .children
                .iter()
                .find(|c| self.state.nodes[**c].active)
            {
                Some(next) => current = *next,
                None => break,
            }
        }
        path
    }

    /// Bounded debug view: per-node last status, the active path, counters and the
    /// recent transition and abort log.
    pub fn debug(&self) -> TreeDebug {
        let tree = &*self.tree;
        let nodes: Vec<NodeDebug> = tree
            .nodes
            .iter()
            .zip(&self.state.nodes)
            .map(|(node, state)| NodeDebug {
                id: node.id.clone(),
                node_type: node.node_type.clone(),
                running: state.active,
                last: state.last,
            })
            .collect();
        TreeDebug {
            ticks: self.state.ticks,
            time: self.state.time,
            last_finished: self.state.last_finished,
            active_path: self.active_path(),
            nodes,
            log: self
                .state
                .log
                .iter()
                .map(|entry| LogRecord {
                    tick: entry.tick,
                    node: tree.nodes[entry.node].id.clone(),
                    event: entry.kind,
                })
                .collect(),
        }
    }
}

/// Last known state of one node.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NodeDebug {
    /// Graph node id.
    pub id: String,
    /// Graph node type.
    pub node_type: String,
    /// Currently between start and completion.
    pub running: bool,
    /// Result of its latest completed run; absent if it never completed.
    pub last: Option<Status>,
}

/// One entry of the bounded transition log.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LogRecord {
    /// Tick number the event happened on.
    pub tick: u64,
    /// Graph node id.
    pub node: String,
    /// What happened to the node.
    pub event: LogEvent,
}

/// The bounded debug view of an agent.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TreeDebug {
    /// Number of ticks run.
    pub ticks: u64,
    /// Accumulated tree time in seconds.
    pub time: f64,
    /// Outcome of the most recent complete run of the root.
    pub last_finished: Option<Status>,
    /// Node ids from the root down to the deepest running node (first running
    /// child where a parallel node has several).
    pub active_path: Vec<String>,
    /// Every node in depth-first order.
    pub nodes: Vec<NodeDebug>,
    /// The last [`MAX_LOG`] starts, completions and aborts, oldest first.
    pub log: Vec<LogRecord>,
}

struct Exec<'a> {
    tree: &'a BehaviorTree,
    st: &'a mut State,
    host: &'a mut dyn Host,
    dt: f32,
    aborts: Vec<AbortRecord>,
}
