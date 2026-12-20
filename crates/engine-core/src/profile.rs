//! Bounded CPU wall-clock measurements. No clock values enter simulation state.

use crate::Stage;
use crate::{Error, ErrorKind};
use serde::Serialize;
use std::{collections::VecDeque, time::Duration};

/// The largest frame retention [`EngineApp::set_profile_capacity`](crate::EngineApp::set_profile_capacity) accepts.
pub const MAX_PROFILE_CAPACITY: usize = 10_000;

/// CPU wall-clock time of one stage run inside a frame.
#[derive(Debug, Clone, Serialize)]
pub struct StageTiming {
    /// The stage that ran.
    pub stage: Stage,
    /// Wall-clock duration in nanoseconds, saturating at `u64::MAX`.
    pub duration_ns: u64,
    /// Whether the stage returned without an error.
    pub succeeded: bool,
}

/// CPU wall-clock measurements of one tick.
#[derive(Debug, Clone, Serialize)]
pub struct FrameProfile {
    /// The simulation tick ([`Time::tick`](crate::Time::tick)) this frame executed.
    pub tick: u64,
    /// Wall-clock duration of the whole tick in nanoseconds, saturating at `u64::MAX`.
    pub duration_ns: u64,
    /// All live ECS entities, including Bevy's internal entities.
    pub simulation_entities: u32,
    /// All live entities in the render world, including internal entities.
    pub render_entities: u32,
    /// Whether every stage and the post-update boundary of the tick succeeded.
    pub succeeded: bool,
    /// The stages that ran in this tick, in execution order.
    pub stages: Vec<StageTiming>,
}

/// Aggregate CPU wall-clock measurements of one stage over the app's lifetime.
#[derive(Debug, Clone, Serialize)]
pub struct StageProfile {
    /// The measured stage.
    pub stage: Stage,
    /// How many times the stage ran.
    pub calls: u64,
    /// How many of those runs returned an error.
    pub failures: u64,
    /// Sum of all run durations in nanoseconds, saturating at `u64::MAX`.
    pub total_ns: u64,
    /// Longest run in nanoseconds.
    pub max_ns: u64,
    /// Most recent run in nanoseconds.
    pub last_ns: u64,
}

/// Serializable profile of an [`EngineApp`](crate::EngineApp), from
/// [`EngineApp::profile`](crate::EngineApp::profile).
#[derive(Debug, Clone, Serialize)]
pub struct ProfileSnapshot {
    /// Version of this serialized layout; currently `1`.
    pub schema: u32,
    /// How many of the newest frames are retained.
    pub capacity: usize,
    /// Frames completed since the app was created, retained or not.
    pub frames_recorded: u64,
    /// Completed frames no longer retained (evicted or never kept).
    pub frames_dropped: u64,
    /// Completed frames that did not succeed.
    pub failed_frames: u64,
    /// Oldest to newest. Startup and standalone shutdown are in stage aggregates.
    pub frames: Vec<FrameProfile>,
    /// Aggregates per stage, in execution order.
    pub stages: Vec<StageProfile>,
}

pub(crate) struct Profiler {
    capacity: usize,
    frames_recorded: u64,
    frames_dropped: u64,
    failed_frames: u64,
    frames: VecDeque<FrameProfile>,
    current: Option<FrameProfile>,
    /// Indexed by [`Stage::index`].
    stages: [StageProfile; 6],
}

impl Default for Profiler {
    fn default() -> Self {
        Self {
            capacity: 120,
            frames_recorded: 0,
            frames_dropped: 0,
            failed_frames: 0,
            frames: VecDeque::new(),
            current: None,
            stages: Stage::ALL.map(|stage| StageProfile {
                stage,
                calls: 0,
                failures: 0,
                total_ns: 0,
                max_ns: 0,
                last_ns: 0,
            }),
        }
    }
}

impl Profiler {
    pub(crate) fn set_capacity(&mut self, capacity: usize) -> Result<(), Error> {
        if capacity > MAX_PROFILE_CAPACITY {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                format!("profile capacity exceeds {MAX_PROFILE_CAPACITY}"),
            ));
        }
        self.capacity = capacity;
        while self.frames.len() > capacity {
            self.frames.pop_front();
            self.frames_dropped = self.frames_dropped.saturating_add(1);
        }
        self.frames.shrink_to_fit();
        Ok(())
    }

    pub(crate) fn begin_frame(&mut self, tick: u64) {
        self.current = Some(FrameProfile {
            tick,
            duration_ns: 0,
            simulation_entities: 0,
            render_entities: 0,
            succeeded: true,
            stages: Vec::with_capacity(4),
        });
    }

    pub(crate) fn record_stage(&mut self, stage: Stage, elapsed: Duration, succeeded: bool) {
        let duration_ns = self.record_detached_stage(stage, elapsed, succeeded);
        if let Some(frame) = &mut self.current {
            frame.stages.push(StageTiming {
                stage,
                duration_ns,
                succeeded,
            });
        }
    }

    /// Adds one stage sample to the aggregates only, not to the open frame: a render
    /// stage that ran on another thread belongs to an earlier tick than the open frame.
    /// Returns the sample in nanoseconds.
    pub(crate) fn record_detached_stage(
        &mut self,
        stage: Stage,
        elapsed: Duration,
        succeeded: bool,
    ) -> u64 {
        let duration_ns = nanoseconds(elapsed);
        let aggregate = &mut self.stages[stage.index()];
        aggregate.calls = aggregate.calls.saturating_add(1);
        aggregate.failures = aggregate.failures.saturating_add(u64::from(!succeeded));
        aggregate.total_ns = aggregate.total_ns.saturating_add(duration_ns);
        aggregate.max_ns = aggregate.max_ns.max(duration_ns);
        aggregate.last_ns = duration_ns;
        duration_ns
    }

    pub(crate) fn end_frame(
        &mut self,
        elapsed: Duration,
        simulation_entities: u32,
        render_entities: u32,
        succeeded: bool,
    ) {
        #[allow(clippy::expect_used)] // Invariant: the tick calls begin_frame first.
        let mut frame = self.current.take().expect("begin_frame precedes end_frame");
        frame.duration_ns = nanoseconds(elapsed);
        frame.simulation_entities = simulation_entities;
        frame.render_entities = render_entities;
        frame.succeeded = succeeded;
        self.frames_recorded = self.frames_recorded.saturating_add(1);
        self.failed_frames = self.failed_frames.saturating_add(u64::from(!succeeded));
        if self.capacity == 0 {
            self.frames_dropped = self.frames_dropped.saturating_add(1);
            return;
        }
        if self.frames.len() == self.capacity {
            self.frames.pop_front();
            self.frames_dropped = self.frames_dropped.saturating_add(1);
        }
        self.frames.push_back(frame);
    }

    pub(crate) fn snapshot(&self) -> ProfileSnapshot {
        ProfileSnapshot {
            schema: 1,
            capacity: self.capacity,
            frames_recorded: self.frames_recorded,
            frames_dropped: self.frames_dropped,
            failed_frames: self.failed_frames,
            frames: self.frames.iter().cloned().collect(),
            stages: self.stages.to_vec(),
        }
    }
}

fn nanoseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}
