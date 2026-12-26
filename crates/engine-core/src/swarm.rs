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

/// Wall time split around the interval occupied by agent updates.
#[derive(Clone, Copy, Debug)]
pub struct Step {
    /// Selected path for this invocation.
    pub execution: Execution,
    /// Dispatch and completion outside the worker interval.
    pub scheduling: Duration,
    /// From the first chunk starting to the last finishing, including overlap.
    pub simulation: Duration,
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
        let (execution, simulation) = match (execution, pool) {
            (Execution::Batched(tasks), Some(pool)) => {
                let width = agents.len().div_ceil(tasks);
                let update = &update;
                let spans = pool.scope(|scope| {
                    for (i, chunk) in agents.chunks_mut(width).enumerate() {
                        scope.spawn(async move { visit(chunk, i * width, update) });
                    }
                });
                let count = spans.len();
                let elapsed = spans
                    .into_iter()
                    .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
                    .map_or(Duration::ZERO, |(first, last)| last - first);
                (Execution::Batched(count), elapsed)
            }
            _ => {
                let (first, last) = visit(agents, 0, &update);
                (execution, last - first)
            }
        };
        Step {
            execution,
            scheduling: start.elapsed().saturating_sub(simulation),
            simulation,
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

fn visit<T>(chunk: &mut [T], offset: usize, update: &impl Fn(usize, &mut T)) -> Span {
    let first = Instant::now();
    for (index, agent) in chunk.iter_mut().enumerate() {
        update(offset + index, agent);
    }
    (first, Instant::now())
}
