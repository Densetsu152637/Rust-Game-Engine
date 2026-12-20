use std::{any::TypeId, collections::HashSet, time::Instant};

// Shadows the bevy prelude's `ContextExt` so `.context(..)` resolves to ours.
use crate::{
    Context as ContextExt, Error, ErrorKind, Result,
    error::lift,
    profile::{ProfileSnapshot, Profiler},
};
use engine_ecs::{
    ExtractionSet, RenderWorld,
    bevy_ecs::{
        prelude::*,
        schedule::{LogLevel, ScheduleBuildSettings, ScheduleLabel},
    },
    cleanup_extracted_entities, extract_component,
};
use tracing::{debug, error, info};

/// Startup/update/extract/shutdown use the simulation world; render uses its snapshot.
///
/// Non-exhaustive: later engine versions may add stages, so matches need a `_` arm.
#[derive(ScheduleLabel, Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Stage {
    /// Runs once, the first time the app starts.
    Startup,
    /// The fixed simulation update, run once per tick after [`Time`] advances.
    Update,
    /// Runs after [`Stage::Update`], before the host's post-update boundary.
    PostUpdate,
    /// Copies simulation state into the render world.
    Extract,
    /// Runs on the render world snapshot.
    Render,
    /// Runs once when the app shuts down after it started.
    Shutdown,
}

impl Stage {
    /// Every stage in execution order; [`Stage::index`] is a position in this array.
    pub(crate) const ALL: [Self; 6] = [
        Self::Startup,
        Self::Update,
        Self::PostUpdate,
        Self::Extract,
        Self::Render,
        Self::Shutdown,
    ];

    /// The stage's position in [`Stage::ALL`], used to index per-stage arrays.
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Startup => 0,
            Self::Update => 1,
            Self::PostUpdate => 2,
            Self::Extract => 3,
            Self::Render => 4,
            Self::Shutdown => 5,
        }
    }
}

/// Lifecycle state of one [`EngineApp`] generation.
///
/// Non-exhaustive: later engine versions may add states, so matches need a `_` arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AppState {
    /// Created and accepting systems; startup has not run.
    Configuring,
    /// Startup ran; ticks execute.
    Running,
    /// A stage or the post-update boundary returned an error; only shutdown remains.
    Failed,
    /// Shutdown ran (or the app stopped before starting); create a new generation.
    Stopped,
}

/// Simulation seconds and index of the update currently being executed.
/// Advanced before update systems; never derived from wall-clock timing.
#[derive(Resource, Debug, Clone, Copy, Default)]
pub struct Time {
    /// Seconds simulated by the current update; finite and positive once ticking.
    pub dt: f32,
    /// Total simulated seconds, the sum of every update's `dt`.
    pub elapsed: f64,
    /// One-based index of the current update; zero before the first tick.
    pub tick: u64,
}

/// A system can request stopping at the next phase boundary.
#[derive(Resource, Debug, Clone, Default)]
pub struct RuntimeControl {
    stop_requested: bool,
}

impl RuntimeControl {
    /// Asks the app to stop at the next phase boundary; the request cannot be undone.
    pub fn request_stop(&mut self) {
        self.stop_requested = true;
    }

    /// Whether a stop was requested.
    #[must_use]
    pub fn stop_requested(&self) -> bool {
        self.stop_requested
    }
}

/// One native runtime generation. No window, project schema, or device dependency.
///
/// Schedules reject cycles and unordered conflicting accesses by default. A native
/// schedule can deliberately change its build settings. Bevy cannot diagnose an
/// ordering edge to an unpopulated label or a label in another schedule; callers
/// must register those targets in the same schedule and test the intended order.
/// System panics remain panics: process supervision, not this object, isolates them.
///
/// ```
/// use engine_core::prelude::*;
///
/// #[derive(Component)]
/// struct Distance(f32);
///
/// fn advance(time: Res<Time>, mut distances: Query<&mut Distance>) {
///     for mut distance in &mut distances {
///         distance.0 += time.dt * 2.0;
///     }
/// }
///
/// # fn main() -> engine_core::Result<()> {
/// let mut app = EngineApp::new();
/// let walker = app.world_mut().spawn(Distance(0.0)).id();
/// app.schedule_mut(Stage::Update).add_systems(advance);
/// app.run_fixed(60, 0.25)?;
///
/// assert_eq!(app.state(), AppState::Stopped);
/// assert_eq!(app.time().tick, 60);
/// let distance = app.world().get::<Distance>(walker).map(|distance| distance.0);
/// assert_eq!(distance, Some(30.0));
/// # Ok(())
/// # }
/// ```
pub struct EngineApp {
    world: World,
    render: RenderWorld,
    /// One schedule per stage, indexed by [`Stage::index`].
    schedules: [Schedule; 6],
    extracted_types: HashSet<TypeId>,
    state: AppState,
    profiler: Profiler,
}

impl Default for EngineApp {
    fn default() -> Self {
        Self::new()
    }
}

impl EngineApp {
    /// A configuring app with empty stage schedules, default [`Time`] and
    /// [`RuntimeControl`] resources, and the built-in extraction cleanup.
    #[must_use]
    pub fn new() -> Self {
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<RuntimeControl>();
        let schedules = Stage::ALL.map(|stage| {
            let mut schedule = Schedule::new(stage);
            schedule.set_build_settings(ScheduleBuildSettings {
                ambiguity_detection: LogLevel::Error,
                ..Default::default()
            });
            schedule
        });
        let mut app = Self {
            world,
            render: RenderWorld::default(),
            schedules,
            extracted_types: HashSet::new(),
            state: AppState::Configuring,
            profiler: Profiler::default(),
        };
        app.schedule_mut(Stage::Extract)
            .configure_sets((ExtractionSet::Cleanup, ExtractionSet::Components).chain())
            .add_systems(cleanup_extracted_entities.in_set(ExtractionSet::Cleanup));
        app
    }

    /// The simulation world, used by every stage except [`Stage::Render`].
    #[must_use]
    pub fn world(&self) -> &World {
        &self.world
    }

    /// Mutable simulation world. Removing [`Time`] or [`RuntimeControl`] through it
    /// makes the methods that document a `# Panics` section panic.
    pub fn world_mut(&mut self) -> &mut World {
        &mut self.world
    }

    /// The render world snapshot that [`Stage::Render`] runs on.
    #[must_use]
    pub fn render_world(&self) -> &World {
        self.render.world()
    }

    /// Mutable render world snapshot.
    pub fn render_world_mut(&mut self) -> &mut World {
        self.render.world_mut()
    }

    /// The render world snapshot together with its extraction bookkeeping.
    #[must_use]
    pub fn render_snapshot(&self) -> &RenderWorld {
        &self.render
    }

    /// The current lifecycle state.
    #[must_use]
    pub fn state(&self) -> AppState {
        self.state
    }

    /// Whether startup ran and the app has neither failed nor stopped.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.state == AppState::Running
    }

    /// The simulation time of the current (or last) update.
    ///
    /// # Panics
    ///
    /// Panics if the [`Time`] resource was removed through [`EngineApp::world_mut`].
    #[must_use]
    pub fn time(&self) -> &Time {
        self.world.resource::<Time>()
    }

    /// CPU wall-clock timings; independent of deterministic simulation time.
    #[must_use]
    pub fn profile(&self) -> ProfileSnapshot {
        self.profiler.snapshot()
    }

    /// Retains the newest frames. Zero disables frame retention, not aggregates.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorKind::InvalidInput`] error if `capacity` exceeds
    /// [`MAX_PROFILE_CAPACITY`](crate::MAX_PROFILE_CAPACITY); the capacity is unchanged.
    pub fn set_profile_capacity(&mut self, capacity: usize) -> Result<()> {
        self.profiler.set_capacity(capacity).map_err(lift)
    }

    /// The schedule of `stage`, for adding systems and configuring sets.
    pub fn schedule_mut(&mut self, stage: Stage) -> &mut Schedule {
        &mut self.schedules[stage.index()]
    }

    /// Installs native change-driven extraction once for this component type.
    pub fn extract_component<T: Component + Clone>(&mut self) -> &mut Self {
        if self.extracted_types.insert(TypeId::of::<T>()) {
            self.schedule_mut(Stage::Extract).add_systems(
                extract_component::<T>
                    .in_set(ExtractionSet::Components)
                    // These systems modify distinct component types in one render
                    // world. Bevy serializes the resource access; either order is valid.
                    .ambiguous_with(ExtractionSet::Components),
            );
        }
        self
    }

    /// Asks the app to stop at the next phase boundary, as a system can through
    /// [`RuntimeControl`].
    ///
    /// # Panics
    ///
    /// Panics if the [`RuntimeControl`] resource was removed through
    /// [`EngineApp::world_mut`].
    pub fn request_stop(&mut self) {
        info!("stop requested by host");
        self.world.resource_mut::<RuntimeControl>().request_stop();
    }

    /// Whether the host or a simulation system requested a stop.
    ///
    /// # Panics
    ///
    /// Panics if the [`RuntimeControl`] resource was removed through
    /// [`EngineApp::world_mut`].
    #[must_use]
    pub fn stop_requested(&self) -> bool {
        self.world.resource::<RuntimeControl>().stop_requested()
    }

    /// Executes startup exactly once. An already running app is unchanged.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorKind::InvalidState`] error if the app already failed or
    /// stopped, and the startup schedule's error (marking the app failed) if the
    /// schedule is invalid.
    ///
    /// # Panics
    ///
    /// A panicking startup system panics through this call.
    pub fn startup(&mut self) -> Result<()> {
        match self.state {
            AppState::Running => return Ok(()),
            AppState::Configuring => {}
            other => {
                return Err(lift(Error::new(
                    ErrorKind::InvalidState,
                    format!("cannot start app in state {other:?}; create a new generation"),
                )));
            }
        }
        info!("engine app starting");
        self.state = AppState::Running;
        let result = self.run_stage(Stage::Startup);
        if result.is_ok() {
            debug!("engine app started");
        }
        result
    }

    /// Advances one fixed update, extraction, and render. A stop request ends
    /// execution after the current phase and runs shutdown. Delta must be finite
    /// and positive. Graph errors mark the app failed; call shutdown for cleanup.
    ///
    /// # Errors
    ///
    /// The errors of [`EngineApp::tick_with_post_update`].
    ///
    /// # Panics
    ///
    /// As [`EngineApp::tick_with_post_update`].
    pub fn tick(&mut self, dt: f32) -> Result<()> {
        self.tick_with_post_update(dt, |_| Ok(()))
    }

    /// Runs a fallible host service boundary after native updates, before extraction.
    /// A returned error marks this generation failed and prevents extraction/render.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorKind::InvalidInput`] error if `dt` is not finite and positive,
    /// the errors of [`EngineApp::startup`] and [`EngineApp::shutdown`] when this tick
    /// starts or stops the app, an error if the tick counter overflows, an
    /// [`ErrorKind::Schedule`] error for an invalid stage schedule, an
    /// [`ErrorKind::InvalidState`] error if the simulation world already holds the
    /// reserved [`RenderWorld`] resource before extraction or an extraction system
    /// removes it, and `post_update`'s own error. Every stage error marks the app
    /// failed.
    ///
    /// # Panics
    ///
    /// Panics if the [`Time`] or [`RuntimeControl`] resource was removed through
    /// [`EngineApp::world_mut`]; a panicking system panics through this call.
    pub fn tick_with_post_update(
        &mut self,
        dt: f32,
        post_update: impl FnOnce(&mut World) -> Result<()>,
    ) -> Result<()> {
        check_dt(dt).map_err(lift)?;
        self.startup()?;
        if self.stop_requested() {
            return self.shutdown();
        }
        {
            let mut time = self.world.resource_mut::<Time>();
            time.tick = time
                .tick
                .checked_add(1)
                .context("simulation tick overflow")
                .map_err(lift)?;
            time.dt = dt;
            time.elapsed += f64::from(dt);
        }
        let started = Instant::now();
        self.profiler.begin_frame(self.time().tick);
        let result = self.tick_stages(post_update);
        self.profiler.end_frame(
            started.elapsed(),
            self.world
                .archetypes()
                .iter()
                .map(|archetype| archetype.len())
                .sum(),
            self.render
                .world()
                .archetypes()
                .iter()
                .map(|archetype| archetype.len())
                .sum(),
            result.is_ok(),
        );
        result
    }

    fn tick_stages(&mut self, post_update: impl FnOnce(&mut World) -> Result<()>) -> Result<()> {
        self.run_stage(Stage::Update)?;
        if self.stop_requested() {
            return self.shutdown();
        }
        let started = Instant::now();
        let result = self
            .execute_stage(Stage::PostUpdate)
            .and_then(|_| post_update(&mut self.world));
        self.profiler
            .record_stage(Stage::PostUpdate, started.elapsed(), result.is_ok());
        if result.is_err() {
            self.state = AppState::Failed;
        }
        result?;
        if self.stop_requested() {
            return self.shutdown();
        }
        for stage in [Stage::Extract, Stage::Render] {
            self.run_stage(stage)?;
            if self.stop_requested() {
                return self.shutdown();
            }
        }
        // Standalone Bevy applications own removal-event maintenance. System
        // change ticks retain independent readers' observations.
        self.world.clear_trackers();
        self.render.world_mut().clear_trackers();
        Ok(())
    }

    /// Runs at most `ticks` updates without sleeping, then shuts down, including
    /// after a returned graph error. Returns the original error with cleanup context.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorKind::InvalidInput`] error if `dt` is not finite and positive,
    /// otherwise the first error of [`EngineApp::startup`] or
    /// [`EngineApp::tick_with_post_update`] (with a shutdown failure as context), or
    /// the error of [`EngineApp::shutdown`].
    ///
    /// # Panics
    ///
    /// As [`EngineApp::tick_with_post_update`].
    pub fn run_fixed(&mut self, ticks: u64, dt: f32) -> Result<()> {
        check_dt(dt).map_err(lift)?;
        let run: Result<()> = (|| {
            self.startup()?;
            for _ in 0..ticks {
                if !self.is_running() || self.stop_requested() {
                    break;
                }
                self.tick(dt)?;
            }
            Ok(())
        })();
        let cleanup = self.shutdown();
        match (run, cleanup) {
            (Err(error), Err(cleanup)) => {
                Err(error.context(format!("shutdown also failed: {cleanup:#}")))
            }
            (Err(error), _) => Err(error),
            (_, result) => result,
        }
    }

    /// Runs shutdown once even after a graph failure. No implicit shutdown in
    /// Drop: hosts must call this before dropping device-owning resources.
    ///
    /// # Errors
    ///
    /// Returns the shutdown schedule's error if it is invalid; the app is stopped
    /// either way.
    ///
    /// # Panics
    ///
    /// Panics if the [`Time`] resource was removed through [`EngineApp::world_mut`]
    /// after startup; a panicking shutdown system panics through this call.
    pub fn shutdown(&mut self) -> Result<()> {
        if self.state == AppState::Stopped {
            return Ok(());
        }
        if self.state == AppState::Configuring {
            self.state = AppState::Stopped;
            return Ok(());
        }
        info!(ticks = self.time().tick, "engine app shutting down");
        let result = self.run_stage(Stage::Shutdown);
        self.state = AppState::Stopped;
        match &result {
            Ok(()) => info!("engine app stopped"),
            Err(error) => error!(%error, "engine app shutdown failed"),
        }
        result
    }

    fn run_stage(&mut self, stage: Stage) -> Result<()> {
        let started = Instant::now();
        let result = tracing::trace_span!("stage", ?stage).in_scope(|| self.execute_stage(stage));
        self.profiler
            .record_stage(stage, started.elapsed(), result.is_ok());
        if let Err(error) = &result {
            error!(?stage, %error, "stage failed; app marked failed");
            self.state = AppState::Failed;
        }
        result
    }

    fn execute_stage(&mut self, stage: Stage) -> Result<()> {
        if stage == Stage::Extract {
            if self.world.contains_resource::<RenderWorld>() {
                return Err(lift(Error::new(
                    ErrorKind::InvalidState,
                    "RenderWorld is reserved for extraction",
                )));
            }
            self.world.insert_resource(std::mem::take(&mut self.render));
        }
        if stage == Stage::Render {
            self.render
                .world_mut()
                .insert_resource(self.world.resource::<RuntimeControl>().clone());
            self.render
                .world_mut()
                .insert_resource(*self.world.resource::<Time>());
        }
        let schedule = &mut self.schedules[stage.index()];
        let world = if stage == Stage::Render {
            self.render.world_mut()
        } else {
            &mut self.world
        };
        let result = schedule
            .initialize(world)
            .map_err(|error| {
                lift(Error::new(
                    ErrorKind::Schedule,
                    format!("{stage:?} schedule is invalid: {error}"),
                ))
            })
            .map(|_| schedule.run(world));
        if stage == Stage::Extract {
            self.render = self.world.remove_resource::<RenderWorld>().ok_or_else(|| {
                lift(Error::new(
                    ErrorKind::InvalidState,
                    "an extraction system removed the reserved RenderWorld",
                ))
            })?;
        }
        if stage == Stage::Render
            && self
                .render
                .world()
                .get_resource::<RuntimeControl>()
                .is_some_and(RuntimeControl::stop_requested)
        {
            info!("stop requested by render systems");
            self.request_stop();
        }
        result
    }
}

fn check_dt(dt: f32) -> std::result::Result<(), Error> {
    if dt.is_finite() && dt > 0.0 {
        Ok(())
    } else {
        Err(Error::new(
            ErrorKind::InvalidInput,
            "dt must be finite and positive seconds",
        ))
    }
}
