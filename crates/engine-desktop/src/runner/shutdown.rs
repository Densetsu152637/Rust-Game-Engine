//! Ending a run: host service teardown, the stop request and cleanup errors.
use super::RunOptions;
use anyhow::Result;
use engine_project::{HostService, Runtime};
use std::sync::atomic::Ordering;

/// Owns the host services. `after_gpu_idle` runs for all of them, in reverse
/// order, exactly once: explicitly after the GPU is idle on a normal finish, or on
/// drop for any early return (a failed `before_graphics`, audio, event-loop or
/// runtime start error), including services whose own `before_graphics` never ran.
pub(super) struct ServiceSet(pub(super) Vec<Box<dyn HostService>>);

impl ServiceSet {
    pub(super) fn finish(&mut self) {
        for service in self.0.iter_mut().rev() {
            service.after_gpu_idle();
        }
        self.0.clear();
    }
}

impl Drop for ServiceSet {
    fn drop(&mut self) {
        self.finish();
    }
}

pub(super) fn combine(result: Result<()>, cleanup: Result<()>) -> Result<()> {
    match (result, cleanup) {
        (Err(error), Err(cleanup)) => {
            Err(error.context(format!("cleanup also failed: {cleanup:#}")))
        }
        (Err(error), _) => Err(error),
        (_, cleanup) => cleanup,
    }
}

pub(super) fn stop_after_error(runtime: &mut Runtime, error: anyhow::Error) -> anyhow::Error {
    match runtime.stop() {
        Ok(()) => error,
        Err(cleanup) => error.context(format!("runtime cleanup also failed: {cleanup}")),
    }
}

pub(super) fn stop_requested(runtime: &Runtime, options: &RunOptions) -> bool {
    options
        .shutdown
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Acquire))
        || runtime.app().stop_requested()
        || !runtime.app().is_running()
}
