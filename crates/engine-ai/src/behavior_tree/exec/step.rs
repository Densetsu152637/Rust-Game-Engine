//! The walk: entering, leaving and aborting nodes, observers and dispatch.
use super::{
    AbortReason, AbortRecord, EPS, Exec, LogEntry, LogEvent, MAX_LOG, ServiceState, evaluate,
};
use crate::behavior_tree::{
    compile::{NativeSite, NodeKind, ServiceKind},
    host::{NativeCall, Status},
};

impl Exec<'_> {
    pub(super) fn log(&mut self, node: usize, kind: LogEvent) {
        if self.st.log.len() == MAX_LOG {
            self.st.log.pop_front();
        }
        self.st.log.push_back(LogEntry {
            tick: self.st.ticks,
            node,
            kind,
        });
    }

    pub(super) fn exec(&mut self, idx: usize) -> Status {
        if !self.st.nodes[idx].active {
            self.enter(idx);
        }
        let status = self.update(idx);
        if status != Status::Running {
            self.leave(idx, status);
        }
        status
    }

    pub(super) fn enter(&mut self, idx: usize) {
        let node = &self.tree.nodes[idx];
        let state = &mut self.st.nodes[idx];
        state.active = true;
        state.started = false;
        state.cursor = 0;
        state.counter = 0;
        state.elapsed = 0.0;
        state.defer_until = 0;
        state.ticked = 0;
        state.abort_flag = false;
        for service in &mut state.services {
            *service = ServiceState::default();
        }
        match node.kind {
            NodeKind::Parallel { .. } => state.results = vec![None; node.children.len()],
            NodeKind::RandomSelector { .. } => {
                let mut order: Vec<usize> = (0..node.children.len()).collect();
                state.rng.shuffle(&mut order);
                state.order = order;
            }
            _ => {}
        }
        self.log(idx, LogEvent::Started);
    }

    pub(super) fn leave(&mut self, idx: usize, status: Status) {
        self.deactivate_services(idx);
        let state = &mut self.st.nodes[idx];
        state.active = false;
        state.last = Some(status);
        self.log(idx, LogEvent::Finished(status));
    }

    /// Interrupts a running subtree, deepest nodes first, giving native tasks and
    /// services their `abort` callback.
    pub(super) fn abort_subtree(&mut self, idx: usize, reason: AbortReason, key: Option<String>) {
        if !self.st.nodes[idx].active {
            return;
        }
        let tree = self.tree;
        if reason != AbortReason::ParentAborted {
            self.aborts.push(AbortRecord {
                node: tree.nodes[idx].id.clone(),
                reason,
                key,
            });
        }
        for &child in tree.nodes[idx].children.iter().rev() {
            self.abort_subtree(child, AbortReason::ParentAborted, None);
        }
        if self.st.nodes[idx].started {
            match &tree.nodes[idx].kind {
                NodeKind::Native(site) => self.native_abort(&tree.nodes[idx].id, site),
                NodeKind::MoveTo { .. } => self.host.cancel_move(),
                _ => {}
            }
        }
        self.deactivate_services(idx);
        let state = &mut self.st.nodes[idx];
        state.active = false;
        state.started = false;
        self.log(idx, LogEvent::Aborted(reason));
    }

    pub(super) fn native_abort(&mut self, node: &str, site: &NativeSite) {
        self.host.native_abort(
            &NativeCall {
                site: site.site,
                node,
                name: &site.name,
                params: &site.params,
            },
            &mut self.st.blackboard,
        );
    }

    pub(super) fn deactivate_services(&mut self, idx: usize) {
        let tree = self.tree;
        for (slot, service) in tree.nodes[idx].services.iter().enumerate() {
            if !self.st.nodes[idx].services[slot].started {
                continue;
            }
            self.st.nodes[idx].services[slot].started = false;
            if let ServiceKind::Native(site) = &service.kind {
                self.native_abort(&service.id, site);
            }
        }
    }

    /// Checks pending blackboard changes against observer conditions; returns how
    /// many aborts they caused.
    pub(super) fn process_observers(&mut self) -> usize {
        let changed = self.st.blackboard.take_changes();
        let tree = self.tree;
        let mut count = 0;
        for key in changed {
            let Some(list) = tree.observers_by_key.get(&key) else {
                continue;
            };
            for &slot in list {
                let observer = &tree.observers[slot];
                let NodeKind::Condition(condition) = &tree.nodes[observer.node].kind else {
                    continue;
                };
                let now = evaluate(condition, &self.st.blackboard);
                let was = std::mem::replace(&mut self.st.nodes[observer.node].condition, now);
                let active = self.st.nodes[observer.node].active;
                if active && observer.abort.aborts_self() && !now {
                    self.st.nodes[observer.node].abort_flag = true;
                    self.aborts.push(AbortRecord {
                        node: tree.nodes[observer.node].id.clone(),
                        reason: AbortReason::ObserverSelf,
                        key: Some(key.clone()),
                    });
                    count += 1;
                } else if !active
                    && now
                    && !was
                    && observer.abort.aborts_lower()
                    && let Some((composite, branch)) = observer.priority
                {
                    let state = &self.st.nodes[composite];
                    if state.active && state.cursor > branch {
                        let running = tree.nodes[composite].children[state.cursor];
                        self.abort_subtree(
                            running,
                            AbortReason::ObserverLowerPriority,
                            Some(key.clone()),
                        );
                        self.st.nodes[composite].cursor = branch;
                        count += 1;
                    }
                }
            }
        }
        count
    }

    pub(super) fn first_child(&mut self, idx: usize) -> Status {
        match self.tree.nodes[idx].children.first() {
            Some(&child) => self.exec(child),
            None => Status::Failure,
        }
    }

    pub(super) fn update(&mut self, idx: usize) -> Status {
        let tree = self.tree;
        match &tree.nodes[idx].kind {
            NodeKind::Root => self.first_child(idx),
            NodeKind::Sequence => {
                self.tick_services(idx);
                self.sequence(idx)
            }
            NodeKind::Selector => {
                self.tick_services(idx);
                self.selector(idx, false)
            }
            NodeKind::RandomSelector { .. } => {
                self.tick_services(idx);
                self.selector(idx, true)
            }
            NodeKind::Parallel { success, failure } => {
                self.tick_services(idx);
                self.parallel(idx, *success, *failure)
            }
            NodeKind::Inverter => match self.first_child(idx) {
                Status::Success => Status::Failure,
                Status::Failure => Status::Success,
                Status::Running => Status::Running,
            },
            NodeKind::ForceSuccess => match self.first_child(idx) {
                Status::Running => Status::Running,
                _ => Status::Success,
            },
            NodeKind::ForceFailure => match self.first_child(idx) {
                Status::Running => Status::Running,
                _ => Status::Failure,
            },
            NodeKind::Repeat {
                count,
                stop_on_failure,
            } => self.repeat(idx, *count, *stop_on_failure),
            NodeKind::Retry { attempts } => self.retry(idx, *attempts),
            NodeKind::Cooldown { duration, lock_on } => self.cooldown(idx, *duration, *lock_on),
            NodeKind::TimeLimit { seconds } => self.time_limit(idx, *seconds),
            NodeKind::Condition(_) => self.condition(idx),
            NodeKind::Wait { seconds } => {
                let state = &mut self.st.nodes[idx];
                if state.ticked != self.st.ticks {
                    state.ticked = self.st.ticks;
                    state.elapsed += f64::from(self.dt);
                }
                if state.elapsed + EPS >= *seconds {
                    Status::Success
                } else {
                    Status::Running
                }
            }
            NodeKind::SetBlackboard { key, value } => {
                match self.st.blackboard.set(key, value.clone()) {
                    Ok(_) => Status::Success,
                    Err(_) => Status::Failure,
                }
            }
            NodeKind::ClearBlackboard { key } => match self.st.blackboard.clear(key) {
                Ok(_) => Status::Success,
                Err(_) => Status::Failure,
            },
            NodeKind::EmitEvent { event, payload } => {
                self.host.emit_event(event, payload);
                Status::Success
            }
            NodeKind::MoveTo { target, timeout } => self.move_to(idx, target, *timeout),
            NodeKind::Native(site) => self.native(idx, site),
        }
    }
}
