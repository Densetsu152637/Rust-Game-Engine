//! Bounded blocking I/O admission on persistent workers. Never submit from an audio callback.

use crate::pools::{disk_pool, synchronous_pool};
use bevy_tasks::TaskPool;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};

/// Each class owns byte credits through completion and result collection.
pub const CLASS_BYTES: u64 = 128 * 1024 * 1024;
const CLASS_JOBS: usize = 32;

/// Admission class. Bevy owns execution order within the admitted set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Priority {
    /// Visible, audio or forced work.
    Urgent,
    /// Speculative reads, cache maintenance and bulk work.
    Background,
}

/// Admission and worker failures. Ordinary operation errors travel inside the job result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IoError {
    /// No admission credit available. Retry on a later tick.
    Busy,
    /// The requested byte window cannot fit.
    TooLarge,
    /// Workers could not start or the result channel closed.
    Unavailable,
    /// The operation unwound.
    Panicked,
}

impl std::fmt::Display for IoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "disk admission: {self:?}")
    }
}

impl std::error::Error for IoError {}

/// A single result. Drop to skip queued work or discard an in-progress result.
#[must_use]
pub struct Job<T> {
    result: Mutex<mpsc::Receiver<Completion<T>>>,
    cancelled: Arc<AtomicBool>,
}

struct Completion<T> {
    outcome: Result<T, IoError>,
    _permit: Permit,
}

impl<T> Job<T> {
    /// Poll without waiting. Stop polling after the first result.
    pub fn try_take(&mut self) -> Option<Result<T, IoError>> {
        let receiver = self
            .result
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        match receiver.try_recv() {
            Ok(result) => Some(result.outcome),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(IoError::Unavailable)),
        }
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[derive(Default)]
struct Credits {
    jobs: AtomicUsize,
    bytes: AtomicU64,
}

impl Credits {
    fn reserve(&self, bytes: u64, limit: usize) -> Result<(), IoError> {
        if bytes > CLASS_BYTES {
            return Err(IoError::TooLarge);
        }
        // Claim a slot first so at most CLASS_JOBS bounded additions can
        // race. Neither credit counter publishes the operation's data.
        if self.jobs.fetch_add(1, Ordering::Relaxed) >= limit {
            self.jobs.fetch_sub(1, Ordering::Relaxed);
            return Err(IoError::Busy);
        }
        if self.bytes.fetch_add(bytes, Ordering::Relaxed) > CLASS_BYTES - bytes {
            self.bytes.fetch_sub(bytes, Ordering::Relaxed);
            self.jobs.fetch_sub(1, Ordering::Relaxed);
            return Err(IoError::Busy);
        }
        Ok(())
    }
}

struct Permit {
    lane: &'static Credits,
    bytes: u64,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.lane.bytes.fetch_sub(self.bytes, Ordering::Relaxed);
        self.lane.jobs.fetch_sub(1, Ordering::Relaxed);
    }
}

fn reserve(priority: Priority, bytes: u64, pool: &TaskPool) -> Result<Permit, IoError> {
    static URGENT: OnceLock<Credits> = OnceLock::new();
    static BACKGROUND: OnceLock<Credits> = OnceLock::new();
    let (lane, limit) = match priority {
        Priority::Urgent => (&URGENT, CLASS_JOBS),
        Priority::Background => (
            &BACKGROUND,
            pool.thread_num().saturating_sub(1).clamp(1, CLASS_JOBS),
        ),
    };
    let lane = lane.get_or_init(Credits::default);
    lane.reserve(bytes, limit)?;
    Ok(Permit { lane, bytes })
}

thread_local! {
    static WINDOW: Cell<Option<u64>> = const { Cell::new(None) };
}

fn execute<T>(bytes: u64, work: impl FnOnce() -> T) -> Result<T, IoError> {
    let previous = WINDOW.replace(Some(bytes));
    let outcome = catch_unwind(AssertUnwindSafe(work)).map_err(|_| IoError::Panicked);
    WINDOW.set(previous);
    outcome
}

/// Submit without waiting for free capacity or a worker. Allocate the payload inside
/// `work` and charge its maximum live byte window, including captured buffers.
///
/// # Errors
/// Returns [`IoError::Busy`] on saturation, [`IoError::TooLarge`]
/// above [`CLASS_BYTES`] or [`IoError::Unavailable`] on bootstrap failure.
pub fn try_submit<T: Send + 'static>(
    priority: Priority,
    bytes: u64,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<Job<T>, IoError> {
    let pool = disk_pool().ok_or(IoError::Unavailable)?;
    submit(pool, priority, bytes, work)
}

fn submit<T: Send + 'static>(
    pool: &'static TaskPool,
    priority: Priority,
    bytes: u64,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<Job<T>, IoError> {
    let permit = reserve(priority, bytes, pool)?;
    let (sender, receiver) = mpsc::sync_channel(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = cancelled.clone();
    pool.spawn(async move {
        if !flag.load(Ordering::Acquire) {
            let outcome = execute(bytes, work);
            let _ = sender.send(Completion {
                outcome,
                _permit: permit,
            });
        }
    })
    .detach();
    Ok(Job {
        result: Mutex::new(receiver),
        cancelled,
    })
}

/// Synchronous compatibility path for callers allowed to wait. Nested calls
/// reuse the current worker and its byte reservation. Keep the sum of all
/// simultaneously live buffers inside the outer window.
///
/// # Errors
/// Returns admission errors as in [`try_submit`], [`IoError::TooLarge`] if a
/// nested operation exceeds its parent's window, or [`IoError::Panicked`].
pub fn run<T: Send + 'static>(
    priority: Priority,
    bytes: u64,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, IoError> {
    if let Some(window) = WINDOW.get() {
        if bytes > window {
            return Err(IoError::TooLarge);
        }
        return execute(bytes, work);
    }
    // A Bevy I/O worker running a different subsystem's task must never
    // enqueue and wait on its own single-thread pool.
    if crate::registry::Registry::global().is_current(crate::registry::PoolKind::Io) {
        let pool = disk_pool().ok_or(IoError::Unavailable)?;
        let _permit = reserve(priority, bytes, pool)?;
        return execute(bytes, work);
    }
    let pool = synchronous_pool().ok_or(IoError::Unavailable)?;
    let mut job = submit(pool, priority, bytes, work)?;
    job.result
        .get_mut()
        .unwrap_or_else(PoisonError::into_inner)
        .recv()
        .map_err(|_| IoError::Unavailable)?
        .outcome
}

#[cfg(test)]
mod tests;
