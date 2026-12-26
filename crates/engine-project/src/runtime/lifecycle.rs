//! The life of a [`Runtime`]: start, the fixed order of a tick, and stop.
use super::*;
use crate::world::streaming::{StreamingRuntime, StreamingStatus};

impl Runtime {
    /// Start the runtime: check the scene's script and event bindings, prepare the services, run
    /// the app's startup and attach the scripts. Does nothing on a started runtime.
    /// [`Self::tick`] calls this itself.
    ///
    /// # Errors
    ///
    /// `runtime.stopped` after [`Self::stop`]. `script.asset.unregistered` or
    /// `event.handler.unregistered` for a binding without a registered callback, and the errors
    /// of the scene's catalog components and network settings: these leave the runtime
    /// unstarted and not stopped. A failure to prepare the services or acoustics,
    /// `runtime.startup`, or a script that fails to be created stops the runtime.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn start(&mut self) -> Result<()> {
        if self.stopped {
            return Err(Error::new(
                "runtime.stopped",
                "Stopped runtime cannot restart",
            ));
        }
        if self.started {
            return Ok(());
        }
        // Task pools are process-global and must exist before the first schedule
        // run; every host (desktop runner, packaged/headless runtime, editor play,
        // MCP) starts its runtime here.
        let store = self
            .app
            .world()
            .get_resource::<Persistence>()
            .map(|p| p.0.clone());
        crate::threading::start_up(
            &self.project.threading,
            store.as_deref(),
            self.render_thread,
        );
        self.validate_script_bindings(&self.scene)?;
        crate::catalog::hydrate(
            self.app.world_mut(),
            &self.scene,
            &self.project.component_catalog,
        )?;
        self.validate_event_bindings()?;
        crate::networking::validate(self.app.world())?;
        let prepared = (|| {
            crate::sequencer::prepare(self.app.world_mut())?;
            crate::simulation::prepare(self.app.world_mut())?;
            crate::scripting::prepare(self.app.world_mut())?;
            crate::ai::prepare(self.app.world_mut())?;
            crate::transforms::refresh_world_transforms(self.app.world_mut())?;
            self.sync_collision()
        })();
        if let Err(error) = prepared {
            let _ = self.stop();
            return Err(error);
        }
        if let Err(error) = self.start_acoustics() {
            let _ = self.stop();
            return Err(error);
        }
        if let Err(error) = self.app.startup() {
            let error = Error::new("runtime.startup", error.to_string());
            let _ = self.stop();
            return Err(error);
        }
        self.started = true;
        if let Err(error) = self.attach_scripts() {
            let _ = self.stop();
            return Err(error);
        }
        Ok(())
    }
    /// Advance the game by `dt` seconds with `input`, starting the runtime first if needed. A
    /// scene transition requested during the tick happens at its end.
    ///
    /// # Errors
    ///
    /// `runtime.delta.invalid` when `dt` is not finite and positive; the runtime is untouched.
    /// Any other failure, of [`Self::start`], a script, event callback or service, an app system
    /// (`runtime.update`) or a scene transition, stops the runtime.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn tick(&mut self, dt: f32, input: InputSnapshot) -> Result<()> {
        if !dt.is_finite() || dt <= 0.0 {
            return Err(Error::new(
                "runtime.delta.invalid",
                "Delta must be finite positive seconds",
            ));
        }
        if let Err(error) = self.start() {
            let _ = self.stop();
            return Err(error);
        }
        crate::threading::frame_tick(self.app.world_mut());
        let result = self.tick_inner(dt, input);
        if result.is_err() {
            let _ = self.stop();
        }
        result
    }
    fn tick_inner(&mut self, dt: f32, input: InputSnapshot) -> Result<()> {
        self.before_app_tick(dt, input)?;
        self.step_world(dt)?;
        self.after_app_tick(dt)
    }
    /// The part of a tick before the app's own: input, events, UI and scripts.
    pub(super) fn before_app_tick(&mut self, dt: f32, input: InputSnapshot) -> Result<()> {
        self.sync_localization()?;
        let input = crate::input::poll_devices(self.app.world_mut(), input);
        self.apply_input(input);
        crate::networking::validate(self.app.world())?;
        crate::networking::before_step(self.app.world_mut(), dt)?;
        self.attach_scripts()?;
        self.dispatch_events()?;
        self.tick_presentation(dt)?;
        self.update_scripts(dt)?;
        refresh_gameplay_input(self.app.world_mut());
        Ok(())
    }
    /// The part of a tick after the app's own: collision, audio, triggers and the requested
    /// scene transition.
    pub(super) fn after_app_tick(&mut self, dt: f32) -> Result<()> {
        self.sync_collision()?;
        crate::audio::synchronize(self.app.world_mut())?;
        crate::audio::notify_physics_contacts(self.app.world_mut())?;
        self.tick_acoustics(dt)?;
        let triggers = self
            .app
            .world_mut()
            .resource_mut::<gameplay2d::World>()
            .advance_triggers();
        self.app.world_mut().resource_mut::<TriggerEvents>().0 = triggers;
        self.queue_trigger_events()?;
        crate::audio::notify_triggers(self.app.world_mut())?;
        self.retire_detached_scripts()?;
        // The outgoing scene owns strikes during this tick. A transition
        // clears its flash and any pending thunder before extraction.
        weather::tick(
            self.app.world_mut(),
            self.elapsed,
            self.elapsed + f64::from(dt),
        )?;
        let request = self.app.world_mut().resource_mut::<PendingScene>().0.take();
        if let Some(request) = request {
            self.transition(request)?;
        }
        self.ticks += 1;
        self.last_dt = dt;
        self.elapsed += dt as f64;
        Ok(())
    }
    /// Feed `input` to the UI and publish what is left of it for gameplay: nothing but the
    /// focus while controls are locked.
    fn apply_input(&mut self, input: InputSnapshot) {
        let world = self.app.world_mut();
        world.resource_mut::<UiModel>().tick(input);
        let mut gameplay = world.resource::<UiModel>().gameplay_frame();
        if !world.resource::<ControlLocks>().0.is_empty() {
            gameplay = ActionFrame {
                focused: gameplay.focused,
                ..Default::default()
            };
        }
        world.insert_resource(gameplay);
    }
    /// Video, captions and the retained UI, ticked before the scripts run.
    fn tick_presentation(&mut self, dt: f32) -> Result<()> {
        let viewport = self.extract_camera().logical_size;
        let ui_input = self.app.world().resource::<UiModel>().gameplay_frame();
        let ui_text = self.content.ui_text();
        let ui_context = crate::ui_tree::UiTickContext {
            viewport,
            dt,
            text: &ui_text,
        };
        crate::video::tick(self.app.world_mut())?;
        crate::captions::tick(self.app.world_mut(), dt)?;
        crate::ui_tree::tick_world(self.app.world_mut(), &ui_context, &ui_input)?;
        Ok(())
    }
    /// `on_update` of every script whose entity still names its asset, up to the first failure.
    fn update_scripts(&mut self, dt: f32) -> Result<()> {
        let mut scripts = std::mem::take(&mut self.scripts);
        let mut failure = None;
        for script in &mut scripts {
            if self
                .app
                .world()
                .get::<Script>(script.owner)
                .is_some_and(|s| s.asset == script.asset)
                && let Err(error) = invoke_owned(self.app.world_mut(), script.owner, |world| {
                    script.script.on_update(world, script.owner, dt)
                })
            {
                failure = Some(error);
                break;
            }
        }
        self.scripts = scripts;
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(())
    }
    /// The app's update and the fixed order of services that follows it.
    fn step_world(&mut self, dt: f32) -> Result<()> {
        let tick = self.ticks + 1;
        self.app
            .tick_with_post_update(dt, |world| {
                step_services(world, dt, tick).map_err(Into::into)
            })
            .map_err(|e| Error::new("runtime.update", e.to_string()))?;
        Ok(())
    }
    /// Destroy the scripts whose entity no longer names their asset; all of them are destroyed
    /// even when one fails, and the first failure is returned.
    fn retire_detached_scripts(&mut self) -> Result<()> {
        let mut retained = Vec::new();
        let mut retirement_error = None;
        for script in std::mem::take(&mut self.scripts) {
            let still_attached = self
                .app
                .world()
                .get::<Script>(script.owner)
                .is_some_and(|s| s.asset == script.asset);
            if still_attached {
                retained.push(script);
            } else {
                if let Err(error) = destroy_script(self.app.world_mut(), script)
                    && retirement_error.is_none()
                {
                    retirement_error = Some(error);
                }
            }
        }
        self.scripts = retained;
        if let Some(error) = retirement_error {
            return Err(error);
        }
        Ok(())
    }
    /// Run `ticks` ticks of `dt` seconds without input, then stop the runtime.
    ///
    /// # Errors
    ///
    /// The first failing [`Self::tick`], otherwise the failure of [`Self::stop`]. The runtime is
    /// stopped either way.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn run_headless(&mut self, ticks: u64, dt: f32) -> Result<()> {
        let result = (|| {
            for _ in 0..ticks {
                self.tick(dt, ActionFrame::default())?;
            }
            Ok(())
        })();
        let stopped = self.stop();
        result.and(stopped)
    }
    /// Shut down the services, destroy the scripts and their entities and stop the app. A
    /// stopped runtime cannot start again; stopping it again does nothing.
    ///
    /// # Errors
    ///
    /// The first failure of a script's `on_destroy`, the audio shutdown or the app shutdown
    /// (`runtime.shutdown`). Every step still runs and the runtime is stopped.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn stop(&mut self) -> Result<()> {
        if self.stopped {
            return Ok(());
        }
        let mut error = None;
        crate::sequencer::reset(self.app.world_mut());
        weather::stop(self.app.world_mut());
        crate::video::shutdown(self.app.world_mut());
        crate::networking::shutdown(self.app.world_mut());
        crate::scripting::shutdown(self.app.world_mut());
        crate::ai::shutdown(self.app.world_mut());
        for script in std::mem::take(&mut self.scripts).into_iter().rev() {
            if let Err(e) = destroy_script(self.app.world_mut(), script)
                && error.is_none()
            {
                error = Some(e);
            }
        }
        self.app.world_mut().resource_mut::<UiModel>().clear();
        self.app
            .world_mut()
            .resource_mut::<crate::ui_tree::GameUi>()
            .clear();
        crate::ui_tree::reset_world(self.app.world_mut());
        self.app
            .world_mut()
            .resource_mut::<ControlLocks>()
            .0
            .clear();
        self.app.world_mut().resource_mut::<PendingScene>().0 = None;
        let remaining: Vec<_> = crate::walk::with::<OwnedBy>(self.app.world())
            .filter(|e| e.contains::<OwnedBy>())
            .map(|e| e.id())
            .collect();
        for entity in remaining {
            self.app.world_mut().despawn(entity);
        }
        let world = self.app.world_mut();
        if let Some(mut runtime) = world.get_resource_mut::<StreamingRuntime>()
            && let Err(e) = runtime.shutdown()
            && error.is_none()
        {
            error = Some(e);
        }
        world.insert_resource(StreamingStatus::default());
        crate::acoustics::shutdown(self.app.world_mut());
        // Back to the throughput profile with every parked worker released; the
        // next start resumes adapting.
        engine_cpu::suspend_adaptive();
        if let Err(e) = crate::audio::shutdown(self.app.world_mut())
            && error.is_none()
        {
            error = Some(e);
        }
        if let Err(e) = self.app.shutdown()
            && error.is_none()
        {
            error = Some(Error::new("runtime.shutdown", e.to_string()));
        }
        self.stopped = true;
        crate::events::discard_pending(self.app.world_mut());
        if let Some(error) = error {
            Err(error)
        } else {
            Ok(())
        }
    }
}

/// The fixed order of the services that run after the app's update and before its extraction.
pub(super) fn step_services(world: &mut World, dt: f32, tick: u64) -> Result<()> {
    crate::networking::validate(world)?;
    crate::world::pre_simulation(world, dt)?;
    crate::scripting::step(world, dt)?;
    crate::ai::step(world, dt)?;
    crate::sequencer::step(world, dt)?;
    crate::simulation::step(world, dt)?;
    crate::networking::after_step(world, tick)?;
    crate::transforms::refresh_world_transforms(world)?;
    crate::world::post_transforms(world, dt)?;
    Ok(())
}
