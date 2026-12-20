//! Worker parking: taking task-pool workers out of scheduling without stopping
//! them. bevy has no API to stop a worker and `SuspendThread` would freeze one
//! holding a lock, so a park task blocks the worker that runs it on a condvar
//! until released; the pool's other workers steal its queued tasks meanwhile.
//!
//! A park task that lands on a thread that is not one of the pool's registered
//! workers (bevy lets the thread waiting in `scope` run pool tasks) leaves at once
//! instead of blocking it; [`ParkLot::set_target`] spawns a replacement on its next
//! call. Tasks a parked worker had queued with `spawn_local` wait until release.

use bevy_tasks::TaskPool;
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::ThreadId,
};

/// Decides whether the calling thread is a worker that may be parked.
pub(crate) type MemberCheck = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Default)]
struct State {
    /// Workers that should be parked.
    target: usize,
    /// Park tasks spawned and not yet finished (queued or parked).
    outstanding: usize,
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

    /// Body of one park task, on whichever thread runs it.
    fn park(&self, is_member: &dyn Fn() -> bool) {
        let mut state = self.lock();
        if state.outstanding > state.target || !is_member() {
            state.outstanding -= 1;
            return;
        }
        let me = std::thread::current().id();
        state.parked.push(me);
        while state.outstanding <= state.target {
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state.outstanding -= 1;
        state.parked.retain(|thread| *thread != me);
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

    /// Park `target` workers of `pool`: spawn park tasks up to the target (also
    /// replacing any that left a non-worker thread) and release the excess. The
    /// caller keeps `target` below the pool's worker count.
    pub(crate) fn set_target(&self, pool: &TaskPool, target: usize) {
        let spawn = {
            let mut state = self.shared.lock();
            state.target = target;
            let spawn = target.saturating_sub(state.outstanding);
            state.outstanding += spawn;
            spawn
        };
        self.shared.wake.notify_all();
        for _ in 0..spawn {
            let shared = Arc::clone(&self.shared);
            let is_member = Arc::clone(&self.is_member);
            pool.spawn(async move { shared.park(&*is_member) }).detach();
        }
    }

    /// Release every parked worker (queued park tasks leave when they run).
    pub(crate) fn release_all(&self) {
        self.shared.lock().target = 0;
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
        time::{Duration, Instant},
    };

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
        lot.set_target(&pool, 3);
        wait_for("3 parked", || lot.parked().len() == 3);
        let parked: HashSet<ThreadId> = lot.parked().into_iter().collect();
        let workers: HashSet<ThreadId> = registry.snapshot().iter().map(|t| t.id).collect();
        assert!(parked.is_subset(&workers), "only registered workers park");
        let ran = runners(&pool, 32);
        assert_eq!(ran.len(), 1, "one active worker runs everything");
        assert!(ran.is_disjoint(&parked));

        lot.set_target(&pool, 1);
        wait_for("1 parked", || lot.parked().len() == 1);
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
        lot.set_target(&pool, 1);
        wait_for("1 parked", || lot.parked().len() == 1);
        let shared = Arc::clone(&lot.shared);
        drop(lot);
        wait_for("release on drop", || shared.lock().parked.is_empty());
        drop(pool);
    }

    #[test]
    fn a_park_task_on_a_non_worker_thread_leaves_and_is_replaced() {
        let registry = Arc::new(Registry::new());
        let pool = pool(&registry, 2);
        // A member check that rejects every thread: nothing may park.
        let lot = ParkLot::new(Arc::new(|| false));
        lot.set_target(&pool, 1);
        let shared = Arc::clone(&lot.shared);
        wait_for("the task to leave", || shared.lock().outstanding == 0);
        assert!(lot.parked().is_empty());
        lot.set_target(&pool, 1);
        assert_eq!(lot.target(), 1);
        drop(lot);
        drop(pool);
    }
}
