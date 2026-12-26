//! Building bevy's process-global task pools from a [`ThreadPlan`].
//!
//! `ComputeTaskPool`, `AsyncComputeTaskPool` and `IoTaskPool` are set once per
//! process: the first `get_or_init` wins, and bevy's multi-threaded executor
//! initialises the compute pool lazily on the first parallel schedule run. Set-up
//! therefore runs before the first tick, and a later call only reports mismatches.

use crate::{
    mode::AffinityMode,
    pin::{apply_pin, apply_qos},
    plan::{Pin, PoolPlan, ThreadPlan},
    registry::{PoolKind, Registry},
};
use bevy_tasks::{AsyncComputeTaskPool, ComputeTaskPool, IoTaskPool, TaskPool, TaskPoolBuilder};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

/// The mode whose plan built the pools in this process.
static APPLIED: OnceLock<AffinityMode> = OnceLock::new();

/// Only pools built here register their workers for same-pool synchronous calls.
static PLANNED_IO: OnceLock<&'static TaskPool> = OnceLock::new();

/// What [`init_task_pools`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PoolReport {
    /// Pools built from the plan by this call.
    pub built: Vec<&'static str>,
    /// Warnings for pools that already existed and differ from the plan, and for a
    /// mode that differs from the one applied earlier in this process.
    pub mismatches: Vec<String>,
}

/// The warning for a pool that already exists with `existing` threads while the
/// plan wants `planned` (`None`: no requirement); `None` when they agree.
#[must_use]
pub fn pool_mismatch(name: &str, existing: usize, planned: Option<&PoolPlan>) -> Option<String> {
    let planned = planned?;
    (existing != planned.threads()).then(|| {
        format!(
            "{name} task pool already initialised with {existing} threads; the thread plan wants {} (the setting is per process: restart to apply it)",
            planned.threads()
        )
    })
}

/// Build the three pools from `plan` and restrict the calling thread as the plan
/// says. Idempotent: pools that already exist are kept, compared with the plan and
/// reported as mismatches (logged as warnings); this never panics.
pub fn init_task_pools(plan: &ThreadPlan) -> PoolReport {
    let mut report = PoolReport::default();
    if let Some(applied) = APPLIED.get().filter(|applied| **applied != plan.requested) {
        report.mismatches.push(format!(
            "thread affinity {applied} already applied in this process; {} needs a restart",
            plan.requested
        ));
    }
    init_one(&mut report, "compute", plan.compute.as_ref(), |f| {
        ComputeTaskPool::get_or_init(f).thread_num()
    });
    init_one(
        &mut report,
        "async compute",
        plan.async_compute.as_ref(),
        |f| AsyncComputeTaskPool::get_or_init(f).thread_num(),
    );
    if init_one(&mut report, "io", plan.io.as_ref(), |f| {
        IoTaskPool::get_or_init(f).thread_num()
    }) {
        let _ = PLANNED_IO.set(IoTaskPool::get());
    }
    let first = APPLIED.set(plan.requested).is_ok();
    if first && plan.main_thread != Pin::Free {
        match apply_pin(&plan.main_thread) {
            Ok(mechanism) => tracing::info!("main thread {} via {mechanism:?}", plan.main_thread),
            Err(error) => tracing::warn!("main thread not restricted: {error}"),
        }
    }
    for mismatch in &report.mismatches {
        tracing::warn!("{mismatch}");
    }
    report
}

fn init_one(
    report: &mut PoolReport,
    name: &'static str,
    planned: Option<&PoolPlan>,
    get_or_init: impl FnOnce(&mut dyn FnMut() -> TaskPool) -> usize,
) -> bool {
    let Some(planned) = planned else {
        return false;
    };
    let mut built = false;
    let existing = get_or_init(&mut || {
        built = true;
        build(name, planned)
    });
    if built {
        report.built.push(name);
    } else if let Some(mismatch) = pool_mismatch(name, existing, Some(planned)) {
        report.mismatches.push(mismatch);
    }
    built
}

fn build(name: &'static str, planned: &PoolPlan) -> TaskPool {
    let pins = Arc::new(planned.pins.clone());
    let next = Arc::new(AtomicUsize::new(0));
    let qos = planned.qos;
    let label = format!("{name} task pool");
    TaskPoolBuilder::new()
        .num_threads(planned.threads())
        .thread_name(label.clone())
        .on_thread_spawn(move || {
            Registry::global().register_current(PoolKind::from_label(name));
            let index = next.fetch_add(1, Ordering::Relaxed) % pins.len();
            if let Some(qos) = qos {
                apply_qos(qos);
            }
            if let Err(error) = apply_pin(&pins[index]) {
                if error.is_unsupported() {
                    tracing::debug!("{label} thread {index}: {error}");
                } else {
                    tracing::warn!("{label} thread {index} not restricted: {error}");
                }
            }
        })
        .build()
}

/// Never claim Bevy's global slot before the affinity plan is known. Once
/// configured, new work uses its workers, even if bootstrap reads are draining.
pub(crate) fn disk_pool() -> Option<&'static TaskPool> {
    match IoTaskPool::try_get() {
        Some(pool) => Some(pool),
        None => bootstrap(),
    }
}

/// An unregistered host worker cannot safely wait on the host's I/O pool.
pub(crate) fn synchronous_pool() -> Option<&'static TaskPool> {
    PLANNED_IO.get().copied().or_else(bootstrap)
}

fn bootstrap() -> Option<&'static TaskPool> {
    static BOOTSTRAP: OnceLock<Option<TaskPool>> = OnceLock::new();
    BOOTSTRAP
        .get_or_init(|| {
            std::panic::catch_unwind(|| {
                TaskPoolBuilder::new()
                    .num_threads(2)
                    .thread_name("bootstrap disk".into())
                    .build()
            })
            .ok()
        })
        .as_ref()
}
