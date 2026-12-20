//! CPU topology, thread pinning and thread-affinity plans for the engine's task pools.
//!
//! [`start_up`] is the one entry point a runtime calls before its first tick: it
//! detects the topology, reads the process affinity, resolves an [`AffinityMode`]
//! to a [`ThreadPlan`], logs it and builds bevy's compute, async-compute and IO
//! pools from it. [`resolve`] is the pure part, testable on recorded topologies.
//! Modes, fallbacks and per-OS behaviour are documented in `docs/threading.md`.

mod auto;
mod detect;
mod explicit;
mod mode;
mod pin;
mod plan;
mod pools;
mod rng;
mod topology;
#[cfg(windows)]
mod windows_ffi;

pub use detect::{DetectError, detect_topology, process_allowed_set};
pub use mode::{AffinityMode, ParseModeError};
pub use pin::{
    Mechanism, PinError, apply_pin, apply_qos, current_thread_affinity, current_thread_cpu_sets,
    pin_current_thread, restrict_current_thread, restrict_current_thread_hard,
};
pub use plan::{Architecture, Note, Pin, PoolPlan, Qos, ThreadPlan, default_aux_threads, resolve};
pub use pools::{PoolReport, init_task_pools, pool_mismatch};
pub use topology::{CoreClass, CoreSet, LogicalCpu, Platform, Topology, TopologyError};

/// The resolved plan and what building the pools did.
#[derive(Clone, Debug)]
pub struct StartupReport {
    /// The plan the pools were built from.
    pub plan: ThreadPlan,
    /// Pools built and mismatches found.
    pub pools: PoolReport,
}

/// Detect the host, resolve `mode`, log the plan and build the task pools.
/// Call it on the thread doing runtime start-up, before the first schedule runs.
/// Idempotent per process (see [`init_task_pools`]); never fails: a detection
/// error falls back to the uniform rule on `available_parallelism` (logged).
pub fn start_up(mode: AffinityMode) -> StartupReport {
    let plan = match detect_topology() {
        Ok(topology) => {
            let allowed = process_allowed_set(&topology);
            resolve(mode, &topology, &allowed, rng::clock_seed())
        }
        Err(error) => {
            let logical = std::thread::available_parallelism().map_or(1, usize::from);
            ThreadPlan::detection_failed(mode, logical, Platform::host(), error.to_string())
        }
    };
    tracing::info!("{plan}");
    for note in &plan.notes {
        if note.is_warning() {
            tracing::warn!("thread affinity: {note}");
        } else {
            tracing::info!("thread affinity: {note}");
        }
    }
    let pools = init_task_pools(&plan);
    StartupReport { plan, pools }
}
