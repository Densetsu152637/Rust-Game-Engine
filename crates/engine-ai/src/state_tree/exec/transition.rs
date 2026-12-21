//! Transition evaluation, resolution and application, and finishing the tree.
use super::{
    EPS, Exec, LogEvent, LogTarget, MAX_TRANSITIONS_PER_TICK, Phase, Plan, StateChange,
    TransitionRecord,
};
use crate::{
    behavior_tree::Status,
    state_tree::compile::{Target, TaskKind, Trigger},
};
use std::cmp::Reverse;

impl Exec<'_> {
    pub(super) fn transitions(&mut self) {
        for _ in 0..MAX_TRANSITIONS_PER_TICK {
            if self.st.phase != Phase::Running {
                return;
            }
            self.report.passes += 1;
            match self.find() {
                Some((t, plan)) => self.apply(t, plan),
                None => {
                    self.finish_unhandled();
                    return;
                }
            }
        }
    }

    /// The first transition that fires now, with its resolved effect.
    pub(super) fn find(&mut self) -> Option<(usize, Plan)> {
        let tree = self.tree;
        let mut candidates: Vec<usize> = self
            .st
            .path
            .iter()
            .flat_map(|&s| tree.states[s].transitions.iter().copied())
            .collect();
        candidates.sort_by_key(|&t| {
            let def = &tree.transitions[t];
            (
                Reverse(def.priority),
                Reverse(tree.states[def.owner].depth),
                t,
            )
        });
        let completion = self.completion();
        for t in candidates {
            let def = &tree.transitions[t];
            let depth = tree.states[def.owner].depth;
            let armed = self.st.trans[t].armed;
            let event_here = def
                .event
                .as_ref()
                .is_some_and(|e| self.st.events.contains(e));
            let triggered = match def.trigger {
                Trigger::Tick => true,
                Trigger::Completed => completion.is_some_and(|(d, _)| depth <= d),
                Trigger::Succeeded => {
                    completion.is_some_and(|(d, r)| depth <= d && r == Status::Success)
                }
                Trigger::Failed => {
                    completion.is_some_and(|(d, r)| depth <= d && r == Status::Failure)
                }
                Trigger::Event => armed || event_here,
            };
            if !triggered || !self.conds_pass(&def.conditions) {
                let rt = &mut self.st.trans[t];
                rt.armed = false;
                rt.elapsed = 0.0;
                continue;
            }
            if !armed {
                let rt = &mut self.st.trans[t];
                rt.delay = if def.variance > 0.0 {
                    let unit = (rt.rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64;
                    (def.delay + (unit * 2.0 - 1.0) * def.variance).max(0.0)
                } else {
                    def.delay
                };
                if rt.delay > EPS {
                    rt.armed = true;
                    rt.elapsed = 0.0;
                    if def.trigger == Trigger::Event {
                        self.consume_event(t);
                    }
                    continue;
                }
            } else if self.st.trans[t].elapsed + EPS < self.st.trans[t].delay {
                continue;
            }
            if let Some(plan) = self.resolve(t) {
                if def.trigger == Trigger::Event {
                    self.consume_event(t);
                }
                return Some((t, plan));
            }
        }
        None
    }

    pub(super) fn consume_event(&mut self, t: usize) {
        if let Some(name) = &self.tree.transitions[t].event
            && let Some(at) = self.st.events.iter().position(|e| e == name)
        {
            self.st.events.remove(at);
        }
    }

    pub(super) fn resolve(&self, t: usize) -> Option<Plan> {
        let tree = self.tree;
        let def = &tree.transitions[t];
        let owner = &tree.states[def.owner];
        match def.target {
            Target::Succeeded => Some(Plan::Finish(Status::Success)),
            Target::Failed => Some(Plan::Finish(Status::Failure)),
            Target::State(state) => self.goto(state),
            Target::Parent => owner.parent.and_then(|p| self.goto(p)),
            Target::NextSibling => {
                let siblings = match owner.parent {
                    Some(parent) => &tree.states[parent].children,
                    None => &tree.top,
                };
                let at = siblings.iter().position(|s| *s == def.owner)?;
                siblings[at + 1..].iter().find_map(|&s| self.goto(s))
            }
        }
    }

    /// Plans entering `target`: ancestors already active stay, the target and
    /// everything below are (re-)entered, every newly entered state's enter
    /// conditions must hold.
    pub(super) fn goto(&self, target: usize) -> Option<Plan> {
        let tree = self.tree;
        let mut chain = vec![target];
        let mut at = target;
        while let Some(parent) = tree.states[at].parent {
            chain.push(parent);
            at = parent;
        }
        chain.reverse();
        let last = chain.len() - 1;
        let retained = (0..last)
            .take_while(|&i| self.st.path.get(i) == Some(&chain[i]))
            .count();
        let mut enter = Vec::new();
        for &ancestor in &chain[retained..last] {
            if !self.conds_pass(&tree.states[ancestor].enter) {
                return None;
            }
            enter.push(ancestor);
        }
        self.select(target, &mut enter)
            .then_some(Plan::Goto { retained, enter })
    }

    pub(super) fn apply(&mut self, t: usize, plan: Plan) {
        let tree = self.tree;
        let def = &tree.transitions[t];
        let rt = &mut self.st.trans[t];
        rt.armed = false;
        rt.elapsed = 0.0;
        let leaf = match &plan {
            Plan::Goto { enter, .. } => enter.last().copied(),
            Plan::Finish(_) => None,
        };
        self.log(LogEvent::Transition, LogTarget::Transition(t, leaf));
        let to = leaf.map(|s| tree.states[s].id.clone());
        self.report.transitions.push(TransitionRecord {
            transition: def.id.clone(),
            from: tree.states[def.owner].id.clone(),
            to,
            trigger: def.trigger.as_str(),
        });
        match plan {
            Plan::Goto { retained, enter } => {
                self.exit_from(retained);
                self.enter_all(&enter);
                self.latch_results();
            }
            Plan::Finish(status) => self.finish(status),
        }
    }

    /// Completes the tree when a state completed and no transition at or above it
    /// reacts to that completion (one that merely cannot fire yet still counts).
    pub(super) fn finish_unhandled(&mut self) {
        let tree = self.tree;
        let Some((depth, result)) = self.completion() else {
            return;
        };
        let handled = self.st.path[..=depth].iter().any(|&s| {
            tree.states[s].transitions.iter().any(|&t| {
                matches!(
                    (tree.transitions[t].trigger, result),
                    (Trigger::Completed, _)
                        | (Trigger::Succeeded, Status::Success)
                        | (Trigger::Failed, Status::Failure)
                )
            })
        });
        if !handled {
            self.finish(result);
        }
    }

    /// Exits the active states deeper than `keep`, deepest first. Native tasks and
    /// moves still running are aborted.
    pub(super) fn exit_from(&mut self, keep: usize) {
        let tree = self.tree;
        while self.st.path.len() > keep {
            let Some(state) = self.st.path.pop() else {
                break;
            };
            let def = &tree.states[state];
            for (index, task) in def.tasks.iter().enumerate() {
                let rt = self.st.states[state].tasks[index];
                if !rt.started || rt.done.is_some() {
                    continue;
                }
                match &task.kind {
                    TaskKind::Native(site) => {
                        let call = self.call(&task.id, site);
                        self.host.native_abort(&call, &mut self.st.blackboard);
                    }
                    TaskKind::MoveTo { .. } => self.host.cancel_move(),
                    _ => {}
                }
            }
            for &t in &def.transitions {
                let rt = &mut self.st.trans[t];
                rt.armed = false;
                rt.elapsed = 0.0;
            }
            self.st.states[state].result = None;
            self.log(LogEvent::Exited, LogTarget::State(state));
            self.report.exited.push(def.id.clone());
            self.report
                .changes
                .push(StateChange::Exited(def.id.clone()));
        }
    }

    pub(super) fn finish(&mut self, status: Status) {
        self.exit_from(0);
        self.stop_evaluators();
        self.st.phase = Phase::Finished(status);
        self.st.last_finished = Some(status);
        self.log(LogEvent::Finished(status), LogTarget::Tree);
        self.report.finished = Some(status);
    }
}
