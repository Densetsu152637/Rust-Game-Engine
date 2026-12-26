mod tick;

use std::{
    any::TypeId,
    collections::HashSet,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use crate::{
    CallbackTimings, Error, ErrorKind, Result,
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

/// Reported by [`EngineApp::finish_render`] for systems added to the placeholder
/// [`Stage::Render`] schedule while a [`RenderJob`] was lent.
const DROPPED_RENDER_SYSTEMS: &str =
    "systems added to Stage::Render while its schedule was lent were dropped";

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
    /// Runs on the render world snapshot: in order within [`EngineApp::tick`], or on
    /// any thread through a [`RenderJob`] lent by [`EngineApp::tick_extract`].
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
    /// Process-unique identity, so [`EngineApp::finish_render`] rejects foreign frames.
    id: u64,
    /// Measured duration of a split tick's update half whose extraction is pending.
    /// A duration, not a start instant, so host time between the halves (joining the
    /// render thread, `finish_render`) stays out of the frame profile.
    pending_extract: Option<Duration>,
    /// Tick of the [`RenderJob`] currently lent out, if any.
    lent: Option<u64>,
}

/// Source of [`EngineApp`] identities; only uniqueness matters.
static NEXT_APP_ID: AtomicU64 = AtomicU64::new(0);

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
            id: NEXT_APP_ID.fetch_add(1, Ordering::Relaxed),
            pending_extract: None,
            lent: None,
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

    /// The render world snapshot that [`Stage::Render`] runs on. While a
    /// [`RenderJob`] is lent this is an empty placeholder; the job holds the snapshot.
    #[must_use]
    pub fn render_world(&self) -> &World {
        self.render.world()
    }

    /// Mutable render world snapshot. While a [`RenderJob`] is lent this is an empty
    /// placeholder that [`EngineApp::finish_render`] discards: entities and resources
    /// written to it then are lost without an error.
    pub fn render_world_mut(&mut self) -> &mut World {
        self.render.world_mut()
    }

    /// The render world snapshot together with its extraction bookkeeping.
    ///
    /// While a [`RenderJob`] is lent the snapshot is an empty placeholder with no
    /// entity mapping; the real one returns with [`EngineApp::finish_render`].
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

    /// A handle to capture in systems or callbacks running in this stage.
    #[must_use]
    pub fn callback_timings(&self, stage: Stage) -> CallbackTimings {
        self.profiler.timers[stage.index()].clone()
    }

    /// Schedule a named exclusive world system. For parallel systems, capture
    /// [`Self::callback_timings`] in the existing system instead.
    pub fn add_profiled_system(
        &mut self,
        stage: Stage,
        name: &'static str,
        mut system: impl FnMut(&mut World) + Send + Sync + 'static,
    ) {
        let timer = self.callback_timings(stage);
        let wrapped = move |world: &mut World| timer.measure(name, || system(world));
        self.schedule_mut(stage).add_systems(wrapped);
    }

    /// Enable named callback collection for future stages (off by default).
    /// Render jobs inherit this setting when lent.
    pub fn set_callback_profiling(&mut self, enabled: bool) {
        self.profiler.callbacks_enabled = enabled;
    }

    /// Retains the newest frames. Zero disables frame retention, not aggregates.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorKind::InvalidInput`] error if `capacity` exceeds
    /// [`MAX_PROFILE_CAPACITY`](crate::MAX_PROFILE_CAPACITY); the capacity is unchanged.
    pub fn set_profile_capacity(&mut self, capacity: usize) -> Result<()> {
        self.profiler.set_capacity(capacity)
    }

    /// The schedule of `stage`, for adding systems and configuring sets. While a
    /// [`RenderJob`] is lent, the [`Stage::Render`] schedule travels with it and this
    /// returns an empty placeholder that [`EngineApp::finish_render`] discards: systems
    /// added to it make that call return an error, and other changes to it (set
    /// configuration, executor settings) are lost without one.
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
                return Err(Error::new(
                    ErrorKind::InvalidState,
                    format!("cannot start app in state {other:?}; create a new generation"),
                ));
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

    /// Copies the simulation [`RuntimeControl`] and [`Time`] into the render world.
    fn stage_render_inputs(&mut self) {
        let control = self.world.resource::<RuntimeControl>().clone();
        let time = *self.world.resource::<Time>();
        let world = self.render.world_mut();
        world.insert_resource(control);
        world.insert_resource(time);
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
        check_dt(dt)?;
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
        self.finish_stage(stage, started.elapsed(), result.is_ok());
        if let Err(error) = &result {
            error!(?stage, %error, "stage failed; app marked failed");
            self.state = AppState::Failed;
        }
        result
    }

    fn finish_stage(&mut self, stage: Stage, elapsed: Duration, succeeded: bool) {
        let callbacks = if self.profiler.callbacks_enabled {
            self.profiler.timers[stage.index()].finish()
        } else {
            Vec::new()
        };
        self.profiler
            .record_stage(stage, elapsed, succeeded, callbacks);
    }

    fn execute_stage(&mut self, stage: Stage) -> Result<()> {
        if stage == Stage::Extract {
            if self.world.contains_resource::<RenderWorld>() {
                return Err(Error::new(
                    ErrorKind::InvalidState,
                    "RenderWorld is reserved for extraction",
                ));
            }
            self.world.insert_resource(std::mem::take(&mut self.render));
        }
        if stage == Stage::Render {
            self.stage_render_inputs();
        }
        let schedule = &mut self.schedules[stage.index()];
        let world = if stage == Stage::Render {
            self.render.world_mut()
        } else {
            &mut self.world
        };
        if self.profiler.callbacks_enabled {
            self.profiler.timers[stage.index()].start();
        }
        let result = run_schedule(stage, schedule, world);
        if stage == Stage::Extract {
            self.render = self.world.remove_resource::<RenderWorld>().ok_or_else(|| {
                Error::new(
                    ErrorKind::InvalidState,
                    "an extraction system removed the reserved RenderWorld",
                )
            })?;
        }
        if stage == Stage::Render && render_stop_requested(&self.render) {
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

/// Initializes `schedule` against `world` (reporting an invalid graph) and runs it.
fn run_schedule(stage: Stage, schedule: &mut Schedule, world: &mut World) -> Result<()> {
    schedule
        .initialize(world)
        .map_err(|error| {
            Error::new(
                ErrorKind::Schedule,
                format!("{stage:?} schedule is invalid: {error}"),
            )
        })
        .map(|_| schedule.run(world))
}

/// Whether a render system requested a stop through the render world's
/// [`RuntimeControl`] snapshot.
fn render_stop_requested(render: &RenderWorld) -> bool {
    render
        .world()
        .get_resource::<RuntimeControl>()
        .is_some_and(RuntimeControl::stop_requested)
}

/// The render half of one tick, lent by [`EngineApp::tick_extract`]: the render world
/// snapshot (with that tick's [`Time`] and a [`RuntimeControl`] snapshot) and the
/// [`Stage::Render`] schedule. It is `Send + 'static` and holds nothing of the
/// simulation world, so [`RenderJob::run`] may execute on a render thread while the
/// caller runs the next [`EngineApp::tick_update`]. Return it with
/// [`EngineApp::finish_render`] before the next extraction.
///
/// Render systems run against the frame's render world and, being `'static` values,
/// cannot capture a borrow of the simulation world. The frame itself borrows nothing
/// from the app, so a render thread that owns only the frame has no path to the
/// simulation world. This is rejected because the system borrows `simulation`:
///
/// ```compile_fail
/// use engine_core::prelude::*;
///
/// let mut app = EngineApp::new();
/// let simulation = std::mem::take(app.world_mut());
/// let sim = &simulation;
/// // Rejected: a render system cannot capture a borrow of the simulation world.
/// app.schedule_mut(Stage::Render)
///     .add_systems(move || assert_eq!(sim.entities().len(), 0));
/// ```
///
/// The same system capturing an owned value compiles. This sibling is the control for
/// the example above: the two differ only in the capture, so the rejection is the
/// borrow and not some other error. (Stable rustdoc does not check compile-fail error
/// codes, so the pair, not an error number, carries that guarantee.)
///
/// ```
/// use engine_core::prelude::*;
///
/// let mut app = EngineApp::new();
/// let simulation = std::mem::take(app.world_mut());
/// let count = simulation.entities().len();
/// app.schedule_mut(Stage::Render)
///     .add_systems(move || assert_eq!(count, 0));
/// ```
///
/// Other code given a borrow of the app (for example a scoped thread holding `&app`)
/// can still read [`EngineApp::world`]; the borrow checker then keeps the caller from
/// ticking until that borrow ends. Only the frame is meant to cross to the render thread.
///
/// Dropping a lent frame without returning it (for example when a render system
/// panics on the render thread, which drops the frame with the thread) loses the render
/// world and the [`Stage::Render`] schedule for good. That app generation can no longer
/// extract or tick: [`EngineApp::tick_extract`], [`EngineApp::tick`] and
/// [`EngineApp::tick_with_post_update`] return [`ErrorKind::InvalidState`] errors. The
/// host must call [`EngineApp::shutdown`], which still runs, and build a new app.
///
/// A pipelined loop renders tick K on another thread while tick K+1 updates:
///
/// ```
/// use engine_core::prelude::*;
///
/// #[derive(Component, Clone)]
/// struct Sprite(u32);
///
/// #[derive(Resource, Default)]
/// struct Drawn(u32);
///
/// fn draw(time: Res<Time>, sprites: Query<&Sprite>, mut drawn: ResMut<Drawn>) {
///     assert_eq!(time.tick, 1);
///     drawn.0 += sprites.iter().map(|sprite| sprite.0).sum::<u32>();
/// }
///
/// # fn main() -> engine_core::Result<()> {
/// let mut app = EngineApp::new();
/// app.extract_component::<Sprite>();
/// app.world_mut().spawn(Sprite(3));
/// app.render_world_mut().init_resource::<Drawn>();
/// app.schedule_mut(Stage::Render).add_systems(draw);
///
/// let dt = 1.0 / 60.0;
/// app.tick_update(dt, |_| Ok(()))?;
/// let mut frame = app.tick_extract()?.ok_or_else(|| Error::msg("app stopped"))?;
/// let render = std::thread::spawn(move || {
///     frame.run();
///     frame
/// });
/// // Tick 2's simulation half overlaps tick 1's render.
/// app.tick_update(dt, |_| Ok(()))?;
/// let frame = render.join().map_err(|_| Error::msg("render thread panicked"))?;
/// app.finish_render(frame)?;
/// // Extraction waits for the frame: tick 2 is extracted but not rendered.
/// let frame = app.tick_extract()?.ok_or_else(|| Error::msg("app stopped"))?;
/// app.finish_render(frame)?;
/// app.shutdown()?;
/// assert_eq!(app.render_world().resource::<Drawn>().0, 3);
/// # Ok(())
/// # }
/// ```
///
/// Resources inserted with `insert_non_send_resource` stay bound to the thread that
/// inserted them; do not put them in the render world of a frame run elsewhere.
pub struct RenderJob {
    /// The lending app's identity.
    owner: u64,
    tick: u64,
    render: RenderWorld,
    schedule: Schedule,
    timer: Option<CallbackTimings>,
    outcome: Option<RenderOutcome>,
}

/// How a frame's [`Stage::Render`] went, carried back to the app.
struct RenderOutcome {
    callbacks: Vec<crate::CallbackTiming>,
    elapsed: Duration,
    result: Result<()>,
}

impl RenderJob {
    /// The simulation tick this frame renders.
    #[must_use]
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// The render world snapshot.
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

    /// Whether [`RenderJob::run`] already ran.
    #[must_use]
    pub fn has_run(&self) -> bool {
        self.outcome.is_some()
    }

    /// Runs [`Stage::Render`] on this frame's render world, on the calling thread.
    /// Runs once; later calls do nothing. Returns whether the stage succeeded: its
    /// error, like a stop request, travels with the frame and
    /// [`EngineApp::finish_render`] returns it.
    ///
    /// # Panics
    ///
    /// A panicking render system panics through this call.
    pub fn run(&mut self) -> bool {
        if let Some(outcome) = &self.outcome {
            return outcome.result.is_ok();
        }
        let started = Instant::now();
        if let Some(timer) = &self.timer {
            timer.start();
        }
        let result = tracing::trace_span!("stage", stage = ?Stage::Render)
            .in_scope(|| run_schedule(Stage::Render, &mut self.schedule, self.render.world_mut()));
        if let Err(error) = &result {
            error!(stage = ?Stage::Render, %error, "render frame failed");
        }
        let succeeded = result.is_ok();
        let callbacks = match &self.timer {
            Some(timer) => timer.finish(),
            None => Vec::new(),
        };
        self.outcome = Some(RenderOutcome {
            callbacks,
            elapsed: started.elapsed(),
            result,
        });
        succeeded
    }
}

impl std::fmt::Debug for RenderJob {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RenderJob")
            .field("tick", &self.tick)
            .field("has_run", &self.has_run())
            .finish_non_exhaustive()
    }
}
