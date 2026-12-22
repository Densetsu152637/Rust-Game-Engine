//! A tick in two halves around the sync point of a pipelined host, whose render thread
//! presents the previous frame during the first half (`docs/decisions/render-pipelining.md`).
use super::{lifecycle::step_services, *};
use engine_core::RenderJob;

/// A tick whose first half ran.
pub(super) struct SplitTick {
    dt: f32,
    /// The app reached its extraction; `false` when a stop request ended its tick.
    extract: bool,
}

impl Runtime {
    /// Tell the runtime, before it starts, that the host will render on a thread of its own:
    /// the `auto` compute pool then leaves that thread a CPU. The thread itself calls
    /// `engine_cpu::enter_render_thread`.
    ///
    /// # Errors
    ///
    /// `runtime.started` after startup: the pools exist.
    pub fn reserve_render_thread(&mut self) -> Result<()> {
        if self.started {
            return Err(Error::new(
                "runtime.started",
                "Reserve the render thread before startup",
            ));
        }
        self.render_thread = true;
        Ok(())
    }

    /// The first half of [`Self::tick`]: input, events, UI, scripts and the app's update, up to
    /// but without its extraction. It does not touch the render world or the frame published
    /// to the GPU UI features, so the [`RenderJob`] of the previous tick may still run on
    /// another thread. Call [`Self::frame_boundary`] and [`Self::tick_extract`] next.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::tick`], and `runtime.tick.split` while an earlier split tick waits
    /// for [`Self::tick_extract`]. Unlike `tick`, a failure after startup does **not** stop the
    /// runtime, because the previous frame may still be presented: the host takes its job
    /// back, then calls [`Self::stop`].
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn tick_update(&mut self, dt: f32, input: InputSnapshot) -> Result<()> {
        if !dt.is_finite() || dt <= 0.0 {
            return Err(Error::new(
                "runtime.delta.invalid",
                "Delta must be finite positive seconds",
            ));
        }
        if self.split.is_some() {
            return Err(Error::new(
                "runtime.tick.split",
                "The previous tick_update still waits for tick_extract",
            ));
        }
        if let Err(error) = self.start() {
            let _ = self.stop();
            return Err(error);
        }
        self.before_app_tick(dt, input)?;
        let tick = self.ticks + 1;
        let extract = self
            .app
            .tick_update(dt, |world| {
                step_services(world, dt, tick).map_err(Into::into)
            })
            .map_err(|e| Error::new("runtime.update", e.to_string()))?;
        self.split = Some(SplitTick { dt, extract });
        Ok(())
    }

    /// Drive the adaptive thread placement for one frame, as [`Self::tick`] does by itself. A
    /// host of split ticks calls it once per tick at the sync point, when no system runs on
    /// any thread.
    pub fn frame_boundary(&mut self) {
        crate::threading::frame_tick(self.app.world_mut());
    }

    /// The second half of [`Self::tick`]: the app's extraction, then collision, audio, triggers
    /// and the requested scene transition. Returns the tick's Render stage as a job to run
    /// anywhere and give back to [`Self::finish_render`] before the next `tick_extract`;
    /// `None` when a stop request ended the app's tick.
    ///
    /// # Errors
    ///
    /// `runtime.tick.split` without a [`Self::tick_update`] before it; the runtime is untouched.
    /// Any other failure, `runtime.update` while a job is still lent included, stops the
    /// runtime, as [`Self::tick`] does. A job extracted before the failure is dropped.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn tick_extract(&mut self) -> Result<Option<RenderJob>> {
        let Some(split) = self.split.take() else {
            return Err(Error::new(
                "runtime.tick.split",
                "tick_extract needs a tick_update before it",
            ));
        };
        let result = self.extract_split(&split);
        if result.is_err() {
            let _ = self.stop();
        }
        result
    }

    fn extract_split(&mut self, split: &SplitTick) -> Result<Option<RenderJob>> {
        let job = if split.extract {
            self.app
                .tick_extract()
                .map_err(|e| Error::new("runtime.update", e.to_string()))?
        } else {
            None
        };
        self.after_app_tick(split.dt)?;
        Ok(job)
    }

    /// Take back the job of [`Self::tick_extract`], run or not, and apply what its render
    /// systems did: a stop request they made stops the app here.
    ///
    /// # Errors
    ///
    /// `runtime.update` with the failure of the Render stage, or for a job this runtime did not
    /// lend; it stops the runtime, as [`Self::tick`] does.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn finish_render(&mut self, job: RenderJob) -> Result<()> {
        let result = self
            .app
            .finish_render(job)
            .map_err(|e| Error::new("runtime.update", e.to_string()));
        if result.is_err() {
            let _ = self.stop();
        }
        result
    }
}
