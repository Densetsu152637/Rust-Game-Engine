//! Per-node-kind updates: composites, decorators, leaves and services.
use super::{AbortReason, EPS, Exec, evaluate};
use crate::{
    behavior_tree::{
        compile::{CooldownLock, MoveTarget, NativeSite, NodeKind, Policy, ServiceKind},
        host::{MoveStatus, NativeCall, Status},
    },
    blackboard::BbValue,
};

impl Exec<'_> {
    pub(super) fn sequence(&mut self, idx: usize) -> Status {
        let children = &self.tree.nodes[idx].children;
        loop {
            let cursor = self.st.nodes[idx].cursor;
            let Some(&child) = children.get(cursor) else {
                return Status::Success;
            };
            match self.exec(child) {
                Status::Running => return Status::Running,
                Status::Failure => return Status::Failure,
                Status::Success => self.st.nodes[idx].cursor += 1,
            }
        }
    }

    pub(super) fn selector(&mut self, idx: usize, random: bool) -> Status {
        let children = &self.tree.nodes[idx].children;
        loop {
            let cursor = self.st.nodes[idx].cursor;
            let slot = if random {
                self.st.nodes[idx].order.get(cursor).copied()
            } else {
                Some(cursor)
            };
            let Some(&child) = slot.and_then(|slot| children.get(slot)) else {
                return Status::Failure;
            };
            match self.exec(child) {
                Status::Running => return Status::Running,
                Status::Success => return Status::Success,
                Status::Failure => self.st.nodes[idx].cursor += 1,
            }
        }
    }

    pub(super) fn parallel(&mut self, idx: usize, success: Policy, failure: Policy) -> Status {
        let children = &self.tree.nodes[idx].children;
        let total = children.len();
        let mut results = std::mem::take(&mut self.st.nodes[idx].results);
        for (slot, &child) in children.iter().enumerate() {
            if results[slot].is_none() {
                let status = self.exec(child);
                if status != Status::Running {
                    results[slot] = Some(status);
                }
            }
        }
        let succeeded = results
            .iter()
            .filter(|r| **r == Some(Status::Success))
            .count();
        let failed = results
            .iter()
            .filter(|r| **r == Some(Status::Failure))
            .count();
        let failure_hit = match failure {
            Policy::RequireOne => failed >= 1,
            Policy::RequireAll => failed == total,
        };
        let success_hit = match success {
            Policy::RequireOne => succeeded >= 1,
            Policy::RequireAll => succeeded == total,
        };
        let outcome = if failure_hit {
            Some(Status::Failure)
        } else if success_hit {
            Some(Status::Success)
        } else if succeeded + failed == total {
            Some(Status::Failure)
        } else {
            None
        };
        if outcome.is_some() {
            for (slot, &child) in children.iter().enumerate() {
                if results[slot].is_none() {
                    self.abort_subtree(child, AbortReason::ParallelPolicy, None);
                }
            }
        }
        self.st.nodes[idx].results = results;
        outcome.unwrap_or(Status::Running)
    }

    /// Whether a restarting decorator must wait for a later tick.
    pub(super) fn deferred(&self, idx: usize) -> bool {
        self.st.ticks < self.st.nodes[idx].defer_until
    }

    pub(super) fn repeat(&mut self, idx: usize, count: u32, stop_on_failure: bool) -> Status {
        if self.deferred(idx) {
            return Status::Running;
        }
        match self.first_child(idx) {
            Status::Running => Status::Running,
            Status::Failure if stop_on_failure => Status::Failure,
            _ => {
                let ticks = self.st.ticks;
                let state = &mut self.st.nodes[idx];
                state.counter += 1;
                if state.counter >= count {
                    Status::Success
                } else {
                    state.defer_until = ticks + 1;
                    Status::Running
                }
            }
        }
    }

    pub(super) fn retry(&mut self, idx: usize, attempts: u32) -> Status {
        if self.deferred(idx) {
            return Status::Running;
        }
        match self.first_child(idx) {
            Status::Running => Status::Running,
            Status::Success => Status::Success,
            Status::Failure => {
                let ticks = self.st.ticks;
                let state = &mut self.st.nodes[idx];
                state.counter += 1;
                if state.counter >= attempts {
                    Status::Failure
                } else {
                    state.defer_until = ticks + 1;
                    Status::Running
                }
            }
        }
    }

    pub(super) fn cooldown(&mut self, idx: usize, duration: f64, lock_on: CooldownLock) -> Status {
        let time = self.st.time;
        if !self.st.nodes[idx].started {
            self.st.nodes[idx].started = true;
            if time + EPS < self.st.nodes[idx].locked_until {
                return Status::Failure;
            }
        }
        let status = self.first_child(idx);
        let locks = match (status, lock_on) {
            (Status::Running, _) => false,
            (_, CooldownLock::Any) => true,
            (Status::Success, CooldownLock::Success) | (Status::Failure, CooldownLock::Failure) => {
                true
            }
            _ => false,
        };
        if locks {
            self.st.nodes[idx].locked_until = time + duration;
        }
        status
    }

    pub(super) fn time_limit(&mut self, idx: usize, seconds: f64) -> Status {
        if self.st.nodes[idx].elapsed + EPS >= seconds {
            if let Some(&child) = self.tree.nodes[idx].children.first() {
                self.abort_subtree(child, AbortReason::TimeLimit, None);
            }
            return Status::Failure;
        }
        let status = self.first_child(idx);
        let state = &mut self.st.nodes[idx];
        if state.ticked != self.st.ticks {
            state.ticked = self.st.ticks;
            state.elapsed += f64::from(self.dt);
        }
        status
    }

    pub(super) fn condition(&mut self, idx: usize) -> Status {
        let tree = self.tree;
        let NodeKind::Condition(condition) = &tree.nodes[idx].kind else {
            return Status::Failure;
        };
        if self.st.nodes[idx].abort_flag {
            self.st.nodes[idx].abort_flag = false;
            if let Some(&child) = tree.nodes[idx].children.first() {
                self.abort_subtree(child, AbortReason::ParentAborted, None);
            }
            return Status::Failure;
        }
        if !self.st.nodes[idx].started {
            self.st.nodes[idx].started = true;
            let holds = evaluate(condition, &self.st.blackboard);
            self.st.nodes[idx].condition = holds;
            if !holds {
                return Status::Failure;
            }
        }
        self.first_child(idx)
    }

    pub(super) fn move_to(&mut self, idx: usize, target: &MoveTarget, timeout: f64) -> Status {
        if !self.st.nodes[idx].started {
            let point = match target {
                MoveTarget::Point(point) => *point,
                MoveTarget::Key(key) => match self.st.blackboard.get(key) {
                    Some(BbValue::Vec3(point)) => *point,
                    _ => return Status::Failure,
                },
            };
            self.st.nodes[idx].started = true;
            self.host.request_move(point);
        }
        let state = &mut self.st.nodes[idx];
        if state.ticked != self.st.ticks {
            state.ticked = self.st.ticks;
            state.elapsed += f64::from(self.dt);
        }
        let elapsed = state.elapsed;
        match self.host.move_status() {
            MoveStatus::Arrived => Status::Success,
            MoveStatus::Failed => Status::Failure,
            MoveStatus::Moving if timeout > 0.0 && elapsed + EPS >= timeout => {
                self.host.cancel_move();
                Status::Failure
            }
            MoveStatus::Moving => Status::Running,
        }
    }

    pub(super) fn native(&mut self, idx: usize, site: &NativeSite) -> Status {
        let tree = self.tree;
        let call = NativeCall {
            site: site.site,
            node: &tree.nodes[idx].id,
            name: &site.name,
            params: &site.params,
        };
        if !self.st.nodes[idx].started {
            self.st.nodes[idx].started = true;
            self.st.nodes[idx].ticked = self.st.ticks;
            return self.host.native_start(&call, &mut self.st.blackboard);
        }
        if self.st.nodes[idx].ticked == self.st.ticks {
            return Status::Running;
        }
        self.st.nodes[idx].ticked = self.st.ticks;
        self.host
            .native_tick(&call, &mut self.st.blackboard, self.dt)
    }

    /// Runs the services of a composite that are due. A service runs when its
    /// branch activates and then whenever `interval` seconds have accumulated;
    /// at most once per tick.
    pub(super) fn tick_services(&mut self, idx: usize) {
        let tree = self.tree;
        for (slot, service) in tree.nodes[idx].services.iter().enumerate() {
            let ticks = self.st.ticks;
            let state = &mut self.st.nodes[idx].services[slot];
            if state.last_tick == ticks {
                continue;
            }
            state.last_tick = ticks;
            state.elapsed += f64::from(self.dt);
            let first = !state.started;
            if !first && state.elapsed + EPS < service.interval {
                continue;
            }
            state.started = true;
            state.elapsed = if first {
                0.0
            } else {
                (state.elapsed - service.interval).clamp(0.0, service.interval)
            };
            match &service.kind {
                ServiceKind::Native(site) => {
                    let call = NativeCall {
                        site: site.site,
                        node: &service.id,
                        name: &site.name,
                        params: &site.params,
                    };
                    if first {
                        self.host.native_start(&call, &mut self.st.blackboard);
                    } else {
                        self.host.native_tick(
                            &call,
                            &mut self.st.blackboard,
                            service.interval as f32,
                        );
                    }
                }
                ServiceKind::SetBlackboard { key, value } => {
                    let _ = self.st.blackboard.set(key, value.clone());
                }
                ServiceKind::EmitEvent { event, payload } => {
                    self.host.emit_event(event, payload);
                }
            }
        }
    }
}
