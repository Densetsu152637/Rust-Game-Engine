//! Per-tick steps: evaluators, selection, entering states and ticking tasks.
use super::{
    EPS, Exec, LogEntry, LogEvent, LogTarget, MAX_LOG, Phase, StateChange, StateRt, TaskRt,
    compute, done_of, evaluate, state_result,
};
use crate::{
    behavior_tree::{MoveStatus, NativeCall, Status},
    blackboard::BbValue,
    state_tree::compile::{Cond, EvalKind, MoveTarget, Selection, TaskKind},
};

impl Exec<'_> {
    pub(super) fn log(&mut self, event: LogEvent, target: LogTarget) {
        if self.st.log.len() == MAX_LOG {
            self.st.log.pop_front();
        }
        self.st.log.push_back(LogEntry {
            tick: self.st.ticks,
            event,
            target,
        });
    }

    pub(super) fn conds_pass(&self, conditions: &[Cond]) -> bool {
        conditions.iter().all(|c| evaluate(c, &self.st.blackboard))
    }

    pub(super) fn write(&mut self, key: &str, value: Option<BbValue>) {
        let ok = match value {
            Some(value) => self.st.blackboard.set(key, value).is_ok(),
            None => false,
        };
        if !ok {
            // A missing or mistyped source clears the destination: derived keys
            // never go stale.
            let _ = self.st.blackboard.clear(key);
        }
    }

    pub(super) fn run_evaluators(&mut self) {
        let tree = self.tree;
        let dt = self.dt;
        for (index, evaluator) in tree.evaluators.iter().enumerate() {
            match &evaluator.kind {
                EvalKind::Input { input, key } => {
                    let value = self.host.input(input);
                    self.write(key, value);
                }
                EvalKind::Copy { from, key } => {
                    let value = self.st.blackboard.get(from).cloned();
                    self.write(key, value);
                }
                EvalKind::Compute {
                    op,
                    a,
                    b,
                    key,
                    int_out,
                } => {
                    let value = compute(
                        *op,
                        self.st.blackboard.get(a),
                        b.as_deref().and_then(|b| self.st.blackboard.get(b)),
                        *int_out,
                    );
                    self.write(key, value);
                }
                EvalKind::Native(site) => {
                    let call = NativeCall {
                        site: site.site,
                        node: &evaluator.id,
                        name: &site.name,
                        params: &site.params,
                    };
                    if std::mem::replace(&mut self.st.evaluators_started[index], true) {
                        self.host.evaluator_tick(&call, &mut self.st.blackboard, dt);
                    } else {
                        self.host.evaluator_start(&call, &mut self.st.blackboard);
                    }
                }
            }
        }
    }

    pub(super) fn stop_evaluators(&mut self) {
        let tree = self.tree;
        for (index, evaluator) in tree.evaluators.iter().enumerate() {
            if let EvalKind::Native(site) = &evaluator.kind
                && std::mem::replace(&mut self.st.evaluators_started[index], false)
            {
                let call = NativeCall {
                    site: site.site,
                    node: &evaluator.id,
                    name: &site.name,
                    params: &site.params,
                };
                self.host.evaluator_stop(&call, &mut self.st.blackboard);
            }
        }
    }

    /// Selects and enters the first selectable top-level state, or fails the tree.
    pub(super) fn begin(&mut self) {
        self.st.phase = Phase::Running;
        let tree = self.tree;
        for &top in &tree.top {
            let mut chosen = Vec::new();
            if self.select(top, &mut chosen) {
                self.enter_all(&chosen);
                return;
            }
        }
        self.finish(Status::Failure);
    }

    /// Appends `state` and its selected descendants to `out`; false (leaving `out`
    /// as it was) when the state cannot be selected.
    pub(super) fn select(&self, state: usize, out: &mut Vec<usize>) -> bool {
        let def = &self.tree.states[state];
        if !self.conds_pass(&def.enter) {
            return false;
        }
        out.push(state);
        if def.selection != Selection::SelfOnly {
            let mark = out.len();
            for &child in &def.children {
                if self.select(child, out) {
                    return true;
                }
                out.truncate(mark);
            }
            if !def.children.is_empty() && def.selection == Selection::ChildrenInOrder {
                out.pop();
                return false;
            }
        }
        true
    }

    pub(super) fn call<'t>(
        &self,
        id: &'t str,
        site: &'t crate::behavior_tree::compile::NativeSite,
    ) -> NativeCall<'t> {
        NativeCall {
            site: site.site,
            node: id,
            name: &site.name,
            params: &site.params,
        }
    }

    pub(super) fn enter_all(&mut self, states: &[usize]) {
        for &state in states {
            self.enter(state);
        }
    }

    /// Enters one state: it becomes active, then its tasks start in order.
    pub(super) fn enter(&mut self, state: usize) {
        let tree = self.tree;
        let def = &tree.states[state];
        self.st.path.push(state);
        self.st.states[state] = StateRt {
            tasks: vec![TaskRt::default(); def.tasks.len()],
            result: None,
        };
        for &t in &def.transitions {
            let rt = &mut self.st.trans[t];
            rt.armed = false;
            rt.elapsed = 0.0;
        }
        self.log(LogEvent::Entered, LogTarget::State(state));
        self.report.entered.push(def.id.clone());
        self.report
            .changes
            .push(StateChange::Entered(def.id.clone()));
        for task in 0..def.tasks.len() {
            self.start_task(state, task);
        }
    }

    pub(super) fn start_task(&mut self, state: usize, task: usize) {
        let tree = self.tree;
        let def = &tree.states[state].tasks[task];
        let done = match &def.kind {
            TaskKind::Wait { seconds } => (*seconds <= EPS).then_some(Status::Success),
            TaskKind::SetBlackboard { key, value } => {
                let ok = self.st.blackboard.set(key, value.clone()).is_ok();
                Some(if ok { Status::Success } else { Status::Failure })
            }
            TaskKind::ClearBlackboard { key } => {
                let ok = self.st.blackboard.clear(key).is_ok();
                Some(if ok { Status::Success } else { Status::Failure })
            }
            TaskKind::EmitEvent { event, payload } => {
                self.host.emit_event(event, payload);
                Some(Status::Success)
            }
            TaskKind::MoveTo { target, .. } => {
                let point = match target {
                    MoveTarget::Point(point) => Some(*point),
                    MoveTarget::Key(key) => match self.st.blackboard.get(key) {
                        Some(BbValue::Vec3(point)) => Some(*point),
                        _ => None,
                    },
                };
                match point {
                    Some(point) => {
                        self.host.request_move(point);
                        None
                    }
                    None => Some(Status::Failure),
                }
            }
            TaskKind::Native(site) => {
                let call = self.call(&def.id, site);
                done_of(self.host.native_start(&call, &mut self.st.blackboard))
            }
        };
        self.st.states[state].tasks[task] = TaskRt {
            started: true,
            done,
            elapsed: 0.0,
        };
    }

    pub(super) fn tick_tasks(&mut self) {
        let tree = self.tree;
        for index in 0..self.st.path.len() {
            let state = self.st.path[index];
            for task in 0..tree.states[state].tasks.len() {
                self.tick_task(state, task);
            }
        }
    }

    pub(super) fn tick_task(&mut self, state: usize, task: usize) {
        let tree = self.tree;
        let def = &tree.states[state].tasks[task];
        let rt = self.st.states[state].tasks[task];
        if !rt.started || rt.done.is_some() {
            return;
        }
        let dt = self.dt;
        let mut elapsed = rt.elapsed;
        let done = match &def.kind {
            TaskKind::Wait { seconds } => {
                elapsed += f64::from(dt);
                (elapsed + EPS >= *seconds).then_some(Status::Success)
            }
            TaskKind::MoveTo { timeout, .. } => {
                elapsed += f64::from(dt);
                match self.host.move_status() {
                    MoveStatus::Arrived => Some(Status::Success),
                    MoveStatus::Failed => Some(Status::Failure),
                    MoveStatus::Moving if *timeout > 0.0 && elapsed + EPS >= *timeout => {
                        self.host.cancel_move();
                        Some(Status::Failure)
                    }
                    MoveStatus::Moving => None,
                }
            }
            TaskKind::Native(site) => {
                let call = self.call(&def.id, site);
                done_of(self.host.native_tick(&call, &mut self.st.blackboard, dt))
            }
            _ => None,
        };
        let slot = &mut self.st.states[state].tasks[task];
        slot.elapsed = elapsed;
        slot.done = done;
    }

    /// Records the first completion each active state reaches; it stays until the
    /// state exits.
    pub(super) fn latch_results(&mut self) {
        let tree = self.tree;
        for index in 0..self.st.path.len() {
            let state = self.st.path[index];
            let rt = &self.st.states[state];
            if rt.result.is_none() {
                let result = state_result(&tree.states[state], &rt.tasks);
                self.st.states[state].result = result;
            }
        }
    }

    pub(super) fn advance_timers(&mut self) {
        let tree = self.tree;
        let dt = f64::from(self.dt);
        for &state in &self.st.path {
            for &t in &tree.states[state].transitions {
                let rt = &mut self.st.trans[t];
                if rt.armed {
                    rt.elapsed += dt;
                }
            }
        }
    }

    /// Depth in the path and result of the deepest completed active state.
    pub(super) fn completion(&self) -> Option<(usize, Status)> {
        self.st
            .path
            .iter()
            .enumerate()
            .rev()
            .find_map(|(depth, &s)| self.st.states[s].result.map(|r| (depth, r)))
    }
}
