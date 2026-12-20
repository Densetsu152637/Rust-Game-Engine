//! Worker parking: taking task-pool workers out of scheduling without stopping
//! them. bevy has no API to stop a worker and `SuspendThread` would freeze one
//! holding a lock, so a park task blocks the worker that runs it on a condvar
//! until released; the pool's other workers steal its queued tasks meanwhile.
//!
//! Admission window: any worker waiting in a `scope` (every `par_iter`) runs the
//! global executor and could pick up a park task in the middle of a system, which
//! would then wait for a release that only comes between frames. So park tasks are
//! admitted only inside [`ParkLot::admit`], which the controller calls from
//! `frame_tick`, between frames, when no system runs: it opens admission, spawns
//! the park tasks, waits a bounded time and closes admission. A park task that runs
//! while admission is closed, or on a thread that is not a registered worker of the
//! pool, leaves at once; the next window spawns a replacement. Each window first
//! releases every park, so a park taken by a worker that was inside a non-frame
//! `scope` during a window lasts at most until the next window. Tasks a parked
//! worker had queued with `spawn_local` wait until release.

use bevy_tasks::TaskPool;
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::ThreadId,
    time::{Duration, Instant},
};

/// Decides whether the calling thread is a worker that may be parked.
pub(crate) type MemberCheck = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Default)]
struct State {
    /// Workers that should be parked.
    target: usize,
    /// Park tasks spawned and not yet finished (queued or parked).
    outstanding: usize,
    /// Whether a park task that starts now may park (inside an admission window).
    accepting: bool,
    /// Threads currently blocked in a park task.
    parked: Vec<ThreadId>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait on the condvar until `done` holds or `deadline` passes.
    fn wait_until<'a>(
        &self,
        mut state: MutexGuard<'a, State>,
        deadline: Instant,
        done: impl Fn(&State) -> bool,
    ) -> MutexGuard<'a, State> {
        while !done(&state) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            state = self
                .wake
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        state
    }

    /// Body of one park task, on whichever thread runs it.
    fn park(&self, is_member: &dyn Fn() -> bool) {
        let mut state = self.lock();
        if !state.accepting || state.outstanding > state.target || !is_member() {
            state.outstanding -= 1;
            return;
        }
        let me = std::thread::current().id();
        state.parked.push(me);
        self.wake.notify_all();
        while state.outstanding <= state.target {
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state.outstanding -= 1;
        state.parked.retain(|thread| *thread != me);
        drop(state);
        self.wake.notify_all();
    }
}

/// Parks up to a target number of one pool's workers. Dropping it releases them.
pub(crate) struct ParkLot {
    shared: Arc<Shared>,
    is_member: MemberCheck,
}

impl ParkLot {
    pub(crate) fn new(is_member: MemberCheck) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
                wake: Condvar::new(),
            }),
            is_member,
        }
    }

    /// One admission window of at most `window`: release every park, then open
    /// admission, spawn park tasks up to `target`, wait until `target` workers are
    /// parked (or the window ends) and close admission. Call it only while no
    /// frame work runs on `pool`. The caller keeps `target` below the pool's worker
    /// count; `target` 0 just releases.
    pub(crate) fn admit(&self, pool: &TaskPool, target: usize, window: Duration) {
        let deadline = Instant::now() + window;
        let mut state = self.shared.lock();
        state.accepting = false;
        state.target = 0;
        self.shared.wake.notify_all();
        // Released parks leave quickly; give them at most half the window.
        let release_by = Instant::now() + window / 2;
        state = self
            .shared
            .wait_until(state, release_by, |s| s.parked.is_empty());
        if target == 0 {
            return;
        }
        state.target = target;
        state.accepting = true;
        let spawn = target.saturating_sub(state.outstanding);
        state.outstanding += spawn;
        drop(state);
        self.shared.wake.notify_all();
        for _ in 0..spawn {
            let shared = Arc::clone(&self.shared);
            let is_member = Arc::clone(&self.is_member);
            pool.spawn(async move { shared.park(&*is_member) }).detach();
        }
        let state = self.shared.lock();
        let mut state = self
            .shared
            .wait_until(state, deadline, |s| s.parked.len() >= target);
        state.accepting = false;
    }

    /// Release every parked worker and close admission (queued park tasks leave
    /// when they run).
    pub(crate) fn release_all(&self) {
        let mut state = self.shared.lock();
        state.target = 0;
        state.accepting = false;
        drop(state);
        self.shared.wake.notify_all();
    }

    /// The threads parked right now.
    pub(crate) fn parked(&self) -> Vec<ThreadId> {
        self.shared.lock().parked.clone()
    }

    /// The current target.
    #[cfg(test)]
    pub(crate) fn target(&self) -> usize {
        self.shared.lock().target
    }
}

impl Drop for ParkLot {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{PoolKind, Registry};
    use bevy_tasks::TaskPoolBuilder;
    use std::{
        collections::HashSet,
        sync::{
            Barrier,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };

    /// A generous window: test hosts can be busy.
    const WINDOW: Duration = Duration::from_millis(50);

    fn pool(registry: &Arc<Registry>, threads: usize) -> TaskPool {
        let registry = Arc::clone(registry);
        TaskPoolBuilder::new()
            .num_threads(threads)
            .on_thread_spawn(move || registry.register_current(PoolKind::Compute))
            .build()
    }

    fn lot(registry: &Arc<Registry>) -> ParkLot {
        let registry = Arc::clone(registry);
        ParkLot::new(Arc::new(move || registry.is_current(PoolKind::Compute)))
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Run admission windows until `target` workers are parked.
    fn admit_until(lot: &ParkLot, pool: &TaskPool, target: usize) {
        wait_for("workers to park", || {
            lot.admit(pool, target, WINDOW);
            lot.parked().len() == target
        });
    }

    /// Threads that ran `count` short tasks spawned on `pool`.
    fn runners(pool: &TaskPool, count: usize) -> HashSet<ThreadId> {
        let tasks: Vec<_> = (0..count)
            .map(|_| {
                pool.spawn(async {
                    std::thread::sleep(Duration::from_millis(1));
                    std::thread::current().id()
                })
            })
            .collect();
        tasks.into_iter().map(bevy_tasks::block_on).collect()
    }

    #[test]
    fn parked_workers_take_no_tasks_until_released() {
        let registry = Arc::new(Registry::new());
        let pool = pool(&registry, 4);
        let lot = lot(&registry);
        admit_until(&lot, &pool, 3);
        let parked: HashSet<ThreadId> = lot.parked().into_iter().collect();
        let workers: HashSet<ThreadId> = registry.snapshot().iter().map(|t| t.id).collect();
        assert!(parked.is_subset(&workers), "only registered workers park");
        let ran = runners(&pool, 32);
        assert_eq!(ran.len(), 1, "one active worker runs everything");
        assert!(ran.is_disjoint(&parked));

        admit_until(&lot, &pool, 1);
        assert!(runners(&pool, 64).len() <= 3);

        lot.release_all();
        wait_for("none parked", || lot.parked().is_empty());
        assert_eq!(lot.target(), 0);
        drop(lot);
        drop(pool); // joins the workers: hangs if one stayed parked
    }

    #[test]
    fn dropping_the_lot_releases_its_workers() {
        let registry = Arc::new(Registry::new());
        let pool = pool(&registry, 2);
        let lot = lot(&registry);
        admit_until(&lot, &pool, 1);
        let shared = Arc::clone(&lot.shared);
        drop(lot);
        wait_for("release on drop", || shared.lock().parked.is_empty());
        drop(pool);
    }

    #[test]
    fn a_park_task_on_a_non_worker_thread_leaves() {
        let registry = Arc::new(Registry::new());
        let pool = pool(&registry, 2);
        // A member check that rejects every thread: nothing may park.
        let lot = ParkLot::new(Arc::new(|| false));
        lot.admit(&pool, 1, WINDOW);
        let shared = Arc::clone(&lot.shared);
        wait_for("the task to leave", || shared.lock().outstanding == 0);
        assert!(lot.parked().is_empty());
        drop(lot);
        drop(pool);
    }

    /// Busy work for one scope subtask.
    fn spin(millis: u64) {
        let until = Instant::now() + Duration::from_millis(millis);
        while Instant::now() < until {
            std::hint::spin_loop();
        }
    }

    /// Spawn a pool task that runs 20 nested scopes of busy subtasks (the shape of
    /// a system's `par_iter` on a worker) and wait for it with a 10 s timeout,
    /// calling `meanwhile` until it finishes. The pool is leaked: `scope` inside a
    /// spawned task needs it `'static`.
    fn nested_scopes_finish(pool: &'static TaskPool, mut meanwhile: impl FnMut()) {
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        pool.spawn(async move {
            for _ in 0..20 {
                pool.scope(|scope| {
                    for _ in 0..8 {
                        scope.spawn(async { spin(2) });
                    }
                });
            }
            finished.store(true, Ordering::Release);
        })
        .detach();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done.load(Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "a nested scope hung on a park task"
            );
            meanwhile();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn queued_park_tasks_after_the_window_closed_leave_a_nested_scope_alone() {
        let registry = Arc::new(Registry::new());
        let pool: &'static TaskPool = Box::leak(Box::new(pool(&registry, 2)));
        let lot = lot(&registry);
        // Both workers busy: the window passes with the park task still queued.
        let gate = Arc::new(Barrier::new(3));
        for _ in 0..2 {
            let gate = Arc::clone(&gate);
            pool.spawn(async move {
                gate.wait();
            })
            .detach();
        }
        std::thread::sleep(Duration::from_millis(20));
        lot.admit(pool, 1, Duration::from_millis(3));
        assert!(lot.parked().is_empty());
        gate.wait();
        nested_scopes_finish(pool, || {});
        wait_for("the queued task to leave", || {
            lot.shared.lock().outstanding == 0
        });
        assert!(lot.parked().is_empty());
    }

    #[test]
    fn nested_scopes_finish_while_admission_windows_open_and_close() {
        let registry = Arc::new(Registry::new());
        let pool: &'static TaskPool = Box::leak(Box::new(pool(&registry, 2)));
        let lot = lot(&registry);
        // Windows open every few ms, as frame_tick would once a second; a park
        // taken inside the scope is released by the next window.
        nested_scopes_finish(pool, || lot.admit(pool, 1, Duration::from_millis(3)));
        lot.release_all();
        wait_for("none parked", || lot.parked().is_empty());
    }
}
