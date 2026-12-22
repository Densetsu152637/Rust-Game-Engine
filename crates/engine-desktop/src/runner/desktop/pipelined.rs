//! The redraw of a pipelined run. The first half of a redraw's first tick overlaps the
//! presentation of the previous redraw; everything that extracts or publishes for the
//! renderer comes after the sync point (`docs/decisions/render-pipelining.md`):
//!
//! ```text
//! main    | input, tick 1 update | WAIT | extract 1 | tick 1 rest | ticks 2..n | scene | send |
//! render  | present K ................. | idle                                         | present K+1
//! ```
use super::{DesktopRunner, FIXED_DELTA, Host, combine, host::PipelinedHost, stop_requested};
use crate::FrameStep;
use anyhow::Result;
use engine_project::rendering3d::SceneRenderFrame;

impl DesktopRunner {
    /// The pipelined side; `None` when presenting in place or before the window exists.
    fn pipelined(&mut self) -> Option<&mut PipelinedHost> {
        match &mut self.surface {
            Some(Host::Pipelined(host)) => Some(host),
            Some(Host::InPlace(_)) | None => None,
        }
    }

    /// Run the ticks of `step` and send one frame to the render thread. Returns whether the
    /// run is over; the frame in flight is then taken back by
    /// [`Self::take_back_last_frame`]. A run that stopped presents nothing more.
    pub(super) fn advance_pipelined(
        &mut self,
        width: u32,
        height: u32,
        step: FrameStep,
    ) -> Result<bool> {
        let run = u64::from(step.ticks).min(self.options.ticks - self.ticks);
        for index in 0..run {
            if stop_requested(&self.runtime, &self.options) {
                return Ok(true);
            }
            let started = self.timing.clock();
            self.tick_pipelined(width, height, index + 1 == run)?;
            self.timing.ticked(started);
            // Only the last two ticks of a frame can be presented, so only
            // they are extracted.
            if index + 2 == run {
                self.record_frame()?;
            }
        }
        if run == 0 {
            // Nothing overlaps extraction, so wait first.
            self.sync_point()?;
        }
        if !self.runtime.app().is_running() {
            return Ok(true);
        }
        if run > 0 {
            self.record_frame()?;
        }
        let finished = self.ticks >= self.options.ticks;
        let alpha = if finished {
            // The final frame shows the final tick, not a blend toward it.
            1.0
        } else {
            // The clock of the redraw's start, whether or not a tick ran: successive frames
            // are then as far apart as their redraws. Adding the wait to some of them would
            // make motion uneven.
            step.alpha
        };
        self.send_frame(alpha)?;
        Ok(finished)
    }

    /// One fixed tick around the sync point. The first tick of a redraw waits there for the
    /// previous frame; the later ones find nothing in flight.
    fn tick_pipelined(&mut self, width: u32, height: u32, last: bool) -> Result<()> {
        let (camera, input) = self.prepare_tick(width, height)?;
        // A failure here leaves the frame in flight; ending the run takes it back before it
        // stops the runtime. After a stop request, `tick_extract` below stops the app.
        self.runtime.tick_update(FIXED_DELTA as f32, input)?;
        self.sync_point()?;
        // From here to the send, no system runs on another thread.
        self.runtime.frame_boundary();
        self.return_job()?;
        if let Some(mut job) = self.runtime.tick_extract()? {
            if last {
                if let Some(host) = self.pipelined() {
                    host.job = Some(Box::new(job));
                }
            } else {
                // The render world is a snapshot of changes, so every tick renders once.
                job.run();
                self.runtime.finish_render(job)?;
            }
        }
        let particles = self.runtime.extract_particles()?;
        if let Some(host) = self.pipelined() {
            host.pending.particles.push(particles);
        }
        self.complete_tick(&camera);
        Ok(())
    }

    /// Wait for the render thread to finish the frame in flight and apply what it returned.
    /// Does nothing when nothing is in flight.
    ///
    /// # Errors
    ///
    /// Returns the error of the presentation or its Render stage, or
    /// [`RenderThreadError`](crate::RenderThreadError) when the render thread is lost.
    fn sync_point(&mut self) -> Result<()> {
        let Some(Host::Pipelined(host)) = &mut self.surface else {
            return Ok(());
        };
        let started = self.timing.clock();
        let returned = host.wait(self.runtime.app_mut());
        self.timing.waited(started);
        let Some(returned) = returned? else {
            return Ok(());
        };
        if let Some(presented) = returned.outcome? {
            host.surface_lost |= presented.surface_lost;
            self.present_skipped = !presented.shown;
            self.presented_frames += u64::from(presented.shown);
            self.timing.returned(presented.sample);
            if let Some(statuses) = presented.statuses {
                statuses.publish(&mut self.runtime);
            }
        }
        self.settle_job()
    }

    /// Give the held job back at once when its Render stage failed or asked to stop, so that
    /// takes effect even when no tick is due.
    fn settle_job(&mut self) -> Result<()> {
        if self
            .pipelined()
            .is_some_and(PipelinedHost::job_needs_attention)
        {
            self.return_job()?;
        }
        Ok(())
    }

    /// Give the held job, if any, back to the app.
    fn return_job(&mut self) -> Result<()> {
        if let Some(job) = self.pipelined().and_then(|host| host.job.take()) {
            self.runtime.finish_render(*job)?;
        }
        Ok(())
    }

    /// Extract the scene and send it with the particle ticks. While nothing can be shown, run
    /// the Render stage here and send only the particle ticks, so they do not pile up.
    fn send_frame(&mut self, alpha: f64) -> Result<()> {
        let extracting = self.timing.clock();
        let suspended = self.surface.as_ref().is_some_and(Host::is_suspended);
        let mut scene: Option<SceneRenderFrame> = None;
        let mut cut = false;
        if !self.occluded
            && !suspended
            && let Some(composed) = self.compose_scene(alpha)?
        {
            scene = Some(composed.0);
            cut = composed.1;
        }
        let mut timed = None;
        if scene.is_some() {
            self.timing.extracted(extracting);
            timed = self.timing.sent();
        } else {
            self.timing.skipped();
            self.present_skipped |= suspended && !self.occluded;
            if let Some(job) = self.pipelined().and_then(|host| host.job.as_mut()) {
                job.run();
            }
            self.settle_job()?;
        }
        let Some(Host::Pipelined(host)) = &mut self.surface else {
            return Ok(());
        };
        host.pending.reset_history |= cut;
        if scene.is_none() && host.pending.is_empty() {
            return Ok(());
        }
        host.send(self.runtime.app_mut(), scene, timed)
    }

    /// Present the first frame of a new window and wait for it, so the window can be shown. As
    /// in place, it is not counted and not timed.
    pub(super) fn present_first_frame(&mut self, frame: SceneRenderFrame) -> Result<()> {
        if let Some(Host::Pipelined(host)) = &mut self.surface {
            host.send(self.runtime.app_mut(), Some(frame), None)?;
        }
        self.sync_point()?;
        self.presented_frames = 0;
        self.present_skipped = false;
        Ok(())
    }

    /// The first step of ending a run: take back the frame in flight and give its job to the
    /// app, before the runtime stops. Does nothing in place, and does not wait for a render
    /// thread that is already lost.
    ///
    /// # Errors
    ///
    /// Returns what [`Self::sync_point`] or the Render stage of the last frame reports.
    pub(super) fn take_back_last_frame(&mut self) -> Result<()> {
        let synced = self.sync_point();
        combine(synced, self.return_job())
    }
}
