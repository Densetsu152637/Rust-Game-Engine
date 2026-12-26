use super::*;
use crate::Context as ContextExt;

impl EngineApp {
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
    /// an [`ErrorKind::InvalidState`] error (leaving the app unchanged) while a split
    /// tick awaits [`EngineApp::tick_extract`] or a [`RenderJob`] is lent, the errors
    /// of [`EngineApp::startup`] and [`EngineApp::shutdown`] when this tick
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
        check_dt(dt)?;
        if self.pending_extract.is_some() || self.lent.is_some() {
            return Err(Error::new(
                ErrorKind::InvalidState,
                "a split tick is in progress; finish it with tick_extract and finish_render",
            ));
        }
        if !self.begin_tick(dt)? {
            return self.shutdown();
        }
        let started = Instant::now();
        self.profiler.begin_frame(self.time().tick);
        let result = self.tick_stages(post_update);
        self.end_profile_frame(started.elapsed(), result.is_ok());
        result
    }

    /// The simulation half of a split tick: starts the app if needed, advances [`Time`],
    /// then runs [`Stage::Update`], [`Stage::PostUpdate`] and `post_update` exactly as
    /// [`EngineApp::tick_with_post_update`] does. It does not touch the render world, so
    /// it may run while the previous tick's [`RenderJob`] renders on another thread.
    /// Returns `true` when the tick reached its extraction sync point; call
    /// [`EngineApp::tick_extract`] next. Returns `false` when a stop request ended the
    /// tick. [`Stage::Shutdown`] has not run then, because the previous frame may still be
    /// rendering: `tick_extract` runs it, after that frame came back.
    ///
    /// With pipelining off, call [`EngineApp::tick_with_post_update`] instead: it runs
    /// the same stages in one call and renders in place.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorKind::InvalidState`] error (leaving the app unchanged) if the
    /// previous `tick_update` still awaits [`EngineApp::tick_extract`], otherwise the
    /// errors of [`EngineApp::tick_with_post_update`] for the stages this runs.
    ///
    /// # Panics
    ///
    /// As [`EngineApp::tick_with_post_update`].
    pub fn tick_update(
        &mut self,
        dt: f32,
        post_update: impl FnOnce(&mut World) -> Result<()>,
    ) -> Result<bool> {
        check_dt(dt)?;
        if self.pending_extract.is_some() {
            return Err(Error::new(
                ErrorKind::InvalidState,
                "the previous tick_update still awaits tick_extract",
            ));
        }
        if !self.begin_tick(dt)? {
            return Ok(false);
        }
        let started = Instant::now();
        self.profiler.begin_frame(self.time().tick);
        let result = self.update_stages(post_update);
        if matches!(result, Ok(true)) {
            self.pending_extract = Some(started.elapsed());
        } else {
            self.end_profile_frame(started.elapsed(), result.is_ok());
        }
        result
    }

    /// The sync point of a split tick: runs [`Stage::Extract`] on the caller's thread,
    /// then lends the render half out as a [`RenderJob`] that owns the render world
    /// and the [`Stage::Render`] schedule. Run it anywhere with [`RenderJob::run`] and
    /// return it with [`EngineApp::finish_render`] before the next `tick_extract`.
    /// Returns `None` when a stop request ended the tick, in either half (shutdown runs
    /// here), or the app stopped or failed since [`EngineApp::tick_update`].
    ///
    /// If the previous frame is dropped instead of returned (for example with a render
    /// thread that panicked), this refuses for the rest of the app's life: the host must
    /// call [`EngineApp::shutdown`] and build a new app. See [`RenderJob`].
    ///
    /// The frame profile of a split tick covers Update, PostUpdate and Extract: its
    /// duration is the update half's measured time plus Extract's, so host time spent
    /// between [`EngineApp::tick_update`] and this call is not counted. The render
    /// half's timing joins the stage aggregates when the frame is returned.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorKind::InvalidState`] error (leaving the app unchanged) while
    /// the previous [`RenderJob`] is lent or when no [`EngineApp::tick_update`]
    /// reached extraction (unless the app stopped), the extraction errors of
    /// [`EngineApp::tick_with_post_update`] (marking the app failed), and the error of
    /// [`EngineApp::shutdown`] when a stop request ends the tick.
    ///
    /// # Panics
    ///
    /// Panics if the [`Time`] or [`RuntimeControl`] resource was removed through
    /// [`EngineApp::world_mut`]; a panicking extraction system panics through this call.
    pub fn tick_extract(&mut self) -> Result<Option<RenderJob>> {
        if self.lent.is_some() {
            return Err(Error::new(
                ErrorKind::InvalidState,
                "the previous RenderJob is still lent; return it with finish_render",
            ));
        }
        let Some(update_elapsed) = self.pending_extract.take() else {
            if self.state == AppState::Running && self.stop_requested() {
                // The stop that ended the update half waited for the previous frame.
                self.shutdown()?;
            }
            if self.state == AppState::Stopped {
                return Ok(None);
            }
            return Err(Error::new(
                ErrorKind::InvalidState,
                "tick_extract needs a tick_update that reached extraction",
            ));
        };
        if self.state != AppState::Running {
            // A returned frame stopped or failed the app between the two halves.
            self.end_profile_frame(update_elapsed, self.state == AppState::Stopped);
            return Ok(None);
        }
        let started = Instant::now();
        let result = self.run_stage(Stage::Extract).and_then(|()| {
            if self.stop_requested() {
                self.shutdown().map(|()| false)
            } else {
                Ok(true)
            }
        });
        self.end_profile_frame(update_elapsed + started.elapsed(), result.is_ok());
        if !result? {
            return Ok(None);
        }
        self.world.clear_trackers();
        Ok(Some(self.lend_render()))
    }

    /// Takes back a [`RenderJob`] lent by [`EngineApp::tick_extract`], run or not:
    /// restores the render world and the [`Stage::Render`] schedule, records the render
    /// timing, and applies what the render systems did. A render stop request stops
    /// the app here (shutdown runs), so in a pipelined loop it takes effect within one
    /// presented frame. Hosts that render on another thread call this before the next
    /// [`EngineApp::tick_extract`].
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorKind::InvalidInput`] error if this app did not lend `frame`
    /// (the frame is dropped, so the app that lent it can no longer tick, as for any
    /// dropped [`RenderJob`]: call [`EngineApp::shutdown`] on it and build a new app), the frame's [`Stage::Render`] error (an
    /// [`ErrorKind::Schedule`] error for an invalid schedule; marks a running app
    /// failed), an [`ErrorKind::InvalidState`] error if systems were added to the
    /// placeholder [`Stage::Render`] schedule while the job was lent (they are
    /// dropped; a render stop request still stops the app first), and the error of
    /// [`EngineApp::shutdown`] after a render stop request. When the job carries a
    /// render error and systems were also dropped, the render error is returned with
    /// the dropped-systems report as context.
    ///
    /// # Panics
    ///
    /// As [`EngineApp::shutdown`] when render systems requested a stop.
    pub fn finish_render(&mut self, frame: RenderJob) -> Result<()> {
        if frame.owner != self.id || self.lent != Some(frame.tick) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "this RenderJob was not lent by this app",
            ));
        }
        let RenderJob {
            render,
            schedule,
            outcome,
            ..
        } = frame;
        let placeholder = std::mem::replace(&mut self.schedules[Stage::Render.index()], schedule);
        let dropped_systems = placeholder.systems_len() != 0;
        self.render = render;
        self.lent = None;
        if let Some(outcome) = outcome {
            self.profiler.record_detached_stage(
                Stage::Render,
                outcome.elapsed,
                outcome.result.is_ok(),
                outcome.callbacks,
            );
            if let Err(error) = outcome.result {
                if self.state == AppState::Running {
                    self.state = AppState::Failed;
                }
                return Err(if dropped_systems {
                    error.context(DROPPED_RENDER_SYSTEMS)
                } else {
                    error
                });
            }
        }
        // Apply the frame's stop request and tracker maintenance before reporting
        // dropped placeholder systems, so that error never hides a stop.
        let result = if self.state == AppState::Running && render_stop_requested(&self.render) {
            info!("stop requested by render systems");
            self.request_stop();
            self.shutdown()
        } else {
            self.render.world_mut().clear_trackers();
            Ok(())
        };
        if !dropped_systems {
            return result;
        }
        let dropped = Error::new(ErrorKind::InvalidState, DROPPED_RENDER_SYSTEMS);
        Err(match result {
            Ok(()) => dropped,
            Err(shutdown) => dropped.context(format!("shutdown also failed: {shutdown:#}")),
        })
    }

    /// Starts the app if needed and advances [`Time`] for a new tick. Returns `false`
    /// when a stop request is pending instead; the caller then shuts the app down.
    fn begin_tick(&mut self, dt: f32) -> Result<bool> {
        self.startup()?;
        if self.stop_requested() {
            return Ok(false);
        }
        let mut time = self.world.resource_mut::<Time>();
        time.tick = time
            .tick
            .checked_add(1)
            .context("simulation tick overflow")?;
        time.dt = dt;
        time.elapsed += f64::from(dt);
        Ok(true)
    }

    fn end_profile_frame(&mut self, elapsed: Duration, succeeded: bool) {
        self.profiler.end_frame(
            elapsed,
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
            succeeded,
        );
    }

    /// The in-order tick after [`EngineApp::begin_tick`]: the update half, then Extract
    /// and Render on the caller's thread.
    fn tick_stages(&mut self, post_update: impl FnOnce(&mut World) -> Result<()>) -> Result<()> {
        if !self.update_stages(post_update)? {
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

    /// Update, PostUpdate and the host boundary. Returns `false` when a stop request
    /// ended the tick; the caller then shuts the app down.
    fn update_stages(
        &mut self,
        post_update: impl FnOnce(&mut World) -> Result<()>,
    ) -> Result<bool> {
        self.run_stage(Stage::Update)?;
        if self.stop_requested() {
            return Ok(false);
        }
        let started = Instant::now();
        let result = self.execute_stage(Stage::PostUpdate).and_then(|_| {
            let timer = &self.profiler.timers[Stage::PostUpdate.index()];
            timer.measure("post_update", || post_update(&mut self.world))
        });
        self.finish_stage(Stage::PostUpdate, started.elapsed(), result.is_ok());
        if result.is_err() {
            self.state = AppState::Failed;
        }
        result?;
        Ok(!self.stop_requested())
    }

    /// Moves the render world and the [`Stage::Render`] schedule into a frame.
    fn lend_render(&mut self) -> RenderJob {
        self.stage_render_inputs();
        let tick = self.time().tick;
        self.lent = Some(tick);
        let schedule = std::mem::replace(
            &mut self.schedules[Stage::Render.index()],
            Schedule::new(Stage::Render),
        );
        let timer = self
            .profiler
            .callbacks_enabled
            .then(|| self.callback_timings(Stage::Render));
        RenderJob {
            owner: self.id,
            tick,
            render: std::mem::take(&mut self.render),
            schedule,
            timer,
            outcome: None,
        }
    }
}
