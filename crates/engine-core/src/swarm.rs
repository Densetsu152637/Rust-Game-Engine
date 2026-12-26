//! Bounded, synchronous agent updates inside a scheduled system.

use bevy_tasks::ComputeTaskPool;
use std::time::{Duration, Instant};

const MIN_BATCH: usize = 1024;
const MAX_TASKS: usize = 32;

/// Select per system. Existing schedules and pool configuration stay unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SwarmSchedule {
    /// Process the slice in index order.
    #[default]
    Serial,
    /// Submit disjoint chunks to the engine compute pool when possible.
    Batched,
}

/// Declare the callback's access beyond the supplied agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Reads only immutable inputs. Results must be independent of visit order.
    Independent,
    /// Shared writes or ordering dependencies require ascending index order.
    Conflicting,
}

/// Actual execution path, including the reason for any fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Execution {
    /// Caller requested serial execution.
    Serial,
    /// The callback declared an ordering dependency.
    Conflict,
    /// Fewer than two full batches.
    Small,
    /// No compute pool with at least two workers.
    Unavailable,
    /// Number of disjoint tasks submitted and joined.
    Batched(usize),
}

/// Wall time split into disjoint simulation and scheduling intervals.
#[derive(Clone, Copy, Debug)]
pub struct Step {
    /// Selected path for this invocation.
    pub execution: Execution,
    /// Dispatch plus join, including idle gaps between updates.
    pub scheduling: Duration,
    /// Scheduling before the last task has been submitted.
    pub dispatch: Duration,
    /// Scheduling after submission, through the pool returning its results.
    pub join: Duration,
    /// Time covered by at least one chunk update.
    pub simulation: Duration,
    /// Capacity in bytes of the pool's returned span vector, zero for serial.
    pub result_buffer_bytes: usize,
}

impl SwarmSchedule {
    /// Visit every agent once with its original slice index. All tasks finish
    /// before returning to the ECS scheduler. Use explicit system ordering for
    /// dependencies between systems. Captured shared writes require
    /// [`Access::Conflicting`], even when synchronized.
    ///
    /// # Panics
    /// Propagates callback panics. Updates already made are retained.
    pub fn step<T: Send>(
        self,
        agents: &mut [T],
        access: Access,
        update: impl Fn(usize, &mut T) + Sync,
    ) -> Step {
        let start = Instant::now();
        let pool = ComputeTaskPool::try_get();
        let workers = pool.map_or(0, |pool| pool.thread_num());
        let execution = self.select(agents.len(), access, workers);
        match (execution, pool) {
            (Execution::Batched(tasks), Some(pool)) => {
                let width = agents.len().div_ceil(tasks);
                let update = &update;
                let mut submitted = start;
                let mut spans = pool.scope(|scope| {
                    for (i, chunk) in agents.chunks_mut(width).enumerate() {
                        scope.spawn(async move { visit(chunk, i * width, update) });
                    }
                    submitted = Instant::now();
                });
                let interval = (start, Instant::now());
                let execution = Execution::Batched(spans.len());
                let bytes = spans.capacity() * size_of::<Span>();
                measure(interval, submitted, &mut spans, execution, bytes)
            }
            _ => {
                let span = visit(agents, 0, &update);
                let interval = (start, Instant::now());
                measure(interval, span.0, &mut [span], execution, 0)
            }
        }
    }

    fn select(self, len: usize, access: Access, workers: usize) -> Execution {
        if self == Self::Serial {
            Execution::Serial
        } else if access == Access::Conflicting {
            Execution::Conflict
        } else if len < 2 * MIN_BATCH {
            Execution::Small
        } else if workers < 2 {
            Execution::Unavailable
        } else {
            Execution::Batched((len / MIN_BATCH).min(workers).min(MAX_TASKS))
        }
    }
}

type Span = (Instant, Instant);

fn measure(
    (start, end): Span,
    submitted: Instant,
    spans: &mut [Span],
    execution: Execution,
    result_buffer_bytes: usize,
) -> Step {
    // Submission order need not match start order. Only charge the uncovered
    // tail of each worker span, even when it crosses the submission boundary.
    spans.sort_unstable_by_key(|span| span.0);
    let mut covered_until = start;
    let mut simulation = Duration::ZERO;
    let mut dispatch = submitted - start;
    for &(first, last) in spans.iter() {
        let from = covered_until.max(first);
        simulation += last.saturating_duration_since(from);
        let overlap = last.min(submitted).saturating_duration_since(from);
        dispatch = dispatch.saturating_sub(overlap);
        covered_until = covered_until.max(last);
    }
    let scheduling = (end - start).saturating_sub(simulation);
    Step {
        execution,
        scheduling,
        dispatch,
        join: scheduling.saturating_sub(dispatch),
        simulation,
        result_buffer_bytes,
    }
}

fn visit<T>(chunk: &mut [T], offset: usize, update: &impl Fn(usize, &mut T)) -> Span {
    let first = Instant::now();
    for (index, agent) in chunk.iter_mut().enumerate() {
        update(offset + index, agent);
    }
    (first, Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration as D;

    fn synthetic<const N: usize>(times: [(u64, u64); N]) -> Step {
        let start = Instant::now();
        let at = |n| start + D::from_nanos(n);
        let mut spans = times.map(|(a, b)| (at(a), at(b)));
        let execution = Execution::Batched(N);
        measure((start, at(20)), at(6), &mut spans, execution, 0)
    }

    #[test]
    fn idle_gap_counts_as_scheduling_on_both_sides_of_submission() {
        let step = synthetic([(10, 15), (1, 4)]);
        assert_eq!(step.simulation, D::from_nanos(8));
        assert_eq!(step.dispatch, D::from_nanos(3));
        assert_eq!(step.join, D::from_nanos(9));
        assert_eq!(step.scheduling, D::from_nanos(12));
    }

    #[test]
    fn nested_and_overlapping_updates_count_once() {
        let step = synthetic([(5, 17), (2, 12), (3, 4)]);
        assert_eq!(step.simulation, D::from_nanos(15));
        assert_eq!(step.dispatch, D::from_nanos(2));
        assert_eq!(step.join, D::from_nanos(3));
        assert_eq!(step.scheduling, D::from_nanos(5));
    }
}
