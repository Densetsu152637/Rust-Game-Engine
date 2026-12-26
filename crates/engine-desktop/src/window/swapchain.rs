//! The swapchain of one window and how a frame reaches it. The main thread owns it inside
//! a [`WindowSurface`](super::WindowSurface); a pipelined run moves it to the render thread.
//! What the two owners do differently is their [`SurfaceOwner`].
use super::PresentModeSetting;
use crate::error::{Context, Error, Result, bail};
use crate::present_timing::PresentTiming;
use crate::{GpuContext, GpuRenderer, RenderStats};
use engine_core::bevy_ecs::world::World;
use std::{sync::Arc, time::Instant};
use winit::window::Window;

/// The window calls a presentation makes, which not every thread may make
/// (`docs/decisions/render-pipelining.md`, macOS).
pub(crate) trait SurfaceOwner {
    /// Called right before an image is presented.
    fn pre_present(&self);
    /// A new surface for a lost one, or `None` when this thread may not create it: nothing
    /// is presented then until [`Swapchain::replace_surface`].
    ///
    /// # Errors
    ///
    /// Returns an error if the surface cannot be created.
    fn recreate(&self, gpu: &GpuContext) -> Result<Option<wgpu::Surface<'static>>>;
}

/// The main thread, where every window call is allowed.
impl SurfaceOwner for Arc<Window> {
    fn pre_present(&self) {
        self.pre_present_notify();
    }

    fn recreate(&self, gpu: &GpuContext) -> Result<Option<wgpu::Surface<'static>>> {
        gpu.instance
            .create_surface(self.clone())
            .context("recreating lost surface")
            .map(Some)
    }
}

/// A configured surface with the state of its presentation. It holds its window through the
/// surface, so the window outlives every GPU reference to it.
pub(crate) struct Swapchain {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    mode: ModeSelection,
    suspended: bool,
    /// The surface was lost and its owner could not recreate it.
    lost: bool,
    pacer: crate::PresentPacer,
    /// Present measurements; `None` unless frame timing is on.
    timing: Option<PresentTiming>,
}

struct ModeSelection {
    forced: Option<PresentModeSetting>,
    requested: PresentModeSetting,
}

impl ModeSelection {
    fn new(forced: Option<PresentModeSetting>) -> Self {
        Self {
            forced,
            requested: forced.unwrap_or_default(),
        }
    }

    fn change(&self, requested: PresentModeSetting) -> Option<PresentModeSetting> {
        let next = self.forced.unwrap_or(requested);
        (next != self.requested).then_some(next)
    }
}

impl Swapchain {
    /// Present to `surface`, which was configured with `config`.
    pub(super) fn new(
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        suspended: bool,
        forced: Option<PresentModeSetting>,
    ) -> Self {
        Self {
            surface,
            config,
            mode: ModeSelection::new(forced),
            suspended,
            lost: false,
            pacer: crate::PresentPacer::default(),
            timing: None,
        }
    }

    pub(super) fn surface(&self) -> &wgpu::Surface<'static> {
        &self.surface
    }

    pub(super) fn config(&self) -> &wgpu::SurfaceConfiguration {
        &self.config
    }

    /// Record the configuration the surface was just configured with.
    pub(super) fn set_config(&mut self, config: wgpu::SurfaceConfiguration) {
        self.config = config;
    }

    /// Whether a side is zero, so nothing is presented.
    pub(super) fn is_suspended(&self) -> bool {
        self.suspended
    }

    /// Whether presentation waits for [`Self::replace_surface`].
    pub(crate) fn is_lost(&self) -> bool {
        self.lost
    }

    /// Measure every later present (see [`PresentTiming`]).
    pub(crate) fn enable_timing(&mut self, gpu: &GpuContext) {
        self.timing = Some(PresentTiming::new(gpu));
    }

    /// The present measurements, once [`Self::enable_timing`] ran.
    pub(crate) fn timing_mut(&mut self) -> Option<&mut PresentTiming> {
        self.timing.as_mut()
    }

    /// The present mode in use.
    pub(crate) fn present_mode(&self) -> wgpu::PresentMode {
        self.config.present_mode
    }

    /// Apply the game setting between frames, before acquiring any image.
    ///
    /// # Errors
    ///
    /// Returns an error if the GPU reports a reconfiguration failure.
    pub(crate) fn set_present_mode(
        &mut self,
        gpu: &GpuContext,
        mode: PresentModeSetting,
    ) -> Result<()> {
        let Some(requested) = self.mode.change(mode) else {
            return Ok(());
        };
        if !self.lost {
            let caps = self.surface.get_capabilities(&gpu.adapter);
            let next = requested.supported(&caps.present_modes);
            if next != self.config.present_mode && !self.suspended {
                let mut config = self.config.clone();
                config.present_mode = next;
                self.surface.configure(&gpu.device, &config);
                gpu.check_errors().map_err(Error::external)?;
            }
            self.config.present_mode = next;
        }
        self.mode.requested = requested;
        Ok(())
    }

    /// Resize the surface and `renderer`. A zero side suspends presentation.
    ///
    /// # Errors
    ///
    /// Returns an error if the renderer rejects the size or the GPU reports a failure.
    pub(crate) fn resize(
        &mut self,
        renderer: &mut GpuRenderer,
        width: u32,
        height: u32,
    ) -> Result<()> {
        self.suspended = width == 0 || height == 0;
        if self.suspended {
            return Ok(());
        }
        renderer.resize(width, height)?;
        self.config.width = width;
        self.config.height = height;
        if self.lost {
            // The replacement surface is configured with this size.
            return Ok(());
        }
        self.surface.configure(&renderer.gpu.device, &self.config);
        renderer.gpu.check_errors().map_err(Error::external)
    }

    /// Present to `surface` from now on, in place of a lost one.
    ///
    /// # Errors
    ///
    /// Returns an error if the GPU reports a failure.
    pub(crate) fn replace_surface(
        &mut self,
        gpu: &GpuContext,
        surface: wgpu::Surface<'static>,
    ) -> Result<()> {
        let caps = surface.get_capabilities(&gpu.adapter);
        self.config.present_mode = self.mode.requested.supported(&caps.present_modes);
        self.surface = surface;
        self.lost = false;
        self.surface.configure(&gpu.device, &self.config);
        gpu.check_errors().map_err(Error::external)
    }

    /// Present one real frame. With DLSS Frame Generation active, the
    /// generated frames are presented first, in order, each on its own
    /// swapchain image, then the real frame, paced evenly over the recent
    /// real-frame interval ([`crate::presentation_offsets`]). Returns `None`
    /// when the real frame was not presented (suspended, occluded, lost).
    ///
    /// # Errors
    ///
    /// Returns an error if rendering fails or the surface or device reports a failure.
    ///
    /// # Panics
    ///
    /// Only if an internal invariant is broken; see [`GpuRenderer::render_generated_with_world`]
    /// and [`GpuRenderer::render_scene_without_generation`].
    pub(crate) fn present_scene(
        &mut self,
        renderer: &mut GpuRenderer,
        owner: &impl SurfaceOwner,
        frame: &engine_project::rendering3d::SceneRenderFrame,
        world: Option<&World>,
    ) -> Result<Option<RenderStats>> {
        if self.suspended || self.lost {
            self.pacer.reset();
            renderer.reset_temporal_history();
            return Ok(None);
        }
        let request = frame
            .camera3d
            .as_ref()
            .map(|camera| camera.camera.frame_generation)
            .unwrap_or_default();
        let slots = request.multiplier.clamp(1, 4);
        let surface = (
            self.config.width,
            self.config.height,
            self.config.present_mode,
        );
        let budget = self
            .pacer
            .plan(Instant::now(), surface, slots, renderer.generation_limit());
        if let Some(stats) = renderer.render_window_generation(frame, world, budget)? {
            let start = renderer.generation_start();
            let mut shown = false;
            for index in 0..renderer.generated_frame_count() {
                let slot = renderer.generation_slot(index);
                let deadline = self.pacer.deadline(start, slot);
                if self.pacer.expired(deadline, start, slot) {
                    continue;
                }
                sleep_until(deadline);
                if self.pacer.expired(Instant::now(), start, slot) {
                    continue;
                }
                let expires = self.pacer.expires_at(start, slot);
                let result =
                    self.present_with(renderer, owner, Some(expires), |renderer, view| {
                        renderer.present_generated(index, view)
                    })?;
                match result {
                    Attempt::Expired => continue,
                    Attempt::Missed => {
                        renderer.reset_temporal_history();
                        break;
                    }
                    Attempt::Presented => {}
                }
                self.pacer.presented(Instant::now());
                renderer.note_generated_presented(1);
                shown = true;
            }
            // Always retain one real present, even after an acquire missed.
            let real_slot = if shown { slots as usize - 1 } else { 0 };
            sleep_until(self.pacer.deadline(start, real_slot));
            let real = self.present_with(renderer, owner, None, |renderer, view| {
                renderer.present_real(view)
            })? == Attempt::Presented;
            if real {
                self.pacer.presented(Instant::now());
            } else {
                self.pacer.missed_real();
                renderer.reset_temporal_history();
            }
            return Ok(real.then_some(stats));
        }
        sleep_until(self.pacer.fallback_deadline(Instant::now(), request));
        let mut stats = None;
        // The timer leaves `self` while `present_with` borrows it. Generated frames
        // are drawn before the first acquire, outside this span, and are not timed.
        let mut gpu_timer = self
            .timing
            .as_mut()
            .and_then(|timing| Some((timing.gpu.take()?, timing.frame())));
        let result = self.present_with(renderer, owner, None, |renderer, view| {
            if let Some((timer, index)) = &mut gpu_timer {
                timer.begin(&renderer.gpu, *index);
            }
            stats = Some(renderer.render_scene_without_generation(frame, view, world)?);
            if let Some((timer, _)) = &mut gpu_timer {
                timer.end(&renderer.gpu);
            }
            Ok(())
        });
        if let (Some(timing), Some((timer, _))) = (&mut self.timing, gpu_timer) {
            timing.gpu = Some(timer);
        }
        if result? == Attempt::Presented {
            self.pacer.presented(Instant::now());
        } else {
            self.pacer.missed_real();
            renderer.reset_temporal_history();
        }
        Ok(stats)
    }

    /// Acquire a swapchain image, discarding it if FIFO acquisition used the
    /// remainder of this generated slot. Real images have no expiry.
    fn present_with(
        &mut self,
        renderer: &mut GpuRenderer,
        owner: &impl SurfaceOwner,
        expires: Option<Instant>,
        draw: impl FnOnce(&mut GpuRenderer, &wgpu::TextureView) -> Result<()>,
    ) -> Result<Attempt> {
        if self.lost {
            return Ok(Attempt::Missed);
        }
        let acquiring = self.timing.is_some().then(Instant::now);
        let acquired = self.surface.get_current_texture();
        if let (Some(timing), Some(started)) = (&mut self.timing, acquiring) {
            timing.add_acquire(started.elapsed());
        }
        let (output, suboptimal) = match acquired {
            wgpu::CurrentSurfaceTexture::Success(output) => (output, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(output) => (output, true),
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(Attempt::Missed);
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                renderer.gpu.check_errors().map_err(Error::external)?;
                match owner.recreate(&renderer.gpu)? {
                    Some(surface) => self.replace_surface(&renderer.gpu, surface)?,
                    None => self.lost = true,
                }
                return Ok(Attempt::Missed);
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&renderer.gpu.device, &self.config);
                renderer.gpu.check_errors().map_err(Error::external)?;
                return Ok(Attempt::Missed);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                renderer.gpu.check_errors().map_err(Error::external)?;
                bail!("validation failure acquiring swapchain image");
            }
        };
        let result = after_acquire(expires, Instant::now(), || {
            let view = output.texture.create_view(&Default::default());
            draw(renderer, &view)?;
            owner.pre_present();
            renderer.gpu.queue.present(output);
            Ok(())
        })?;
        if suboptimal {
            self.surface.configure(&renderer.gpu.device, &self.config);
        }
        renderer.gpu.check_errors().map_err(Error::external)?;
        Ok(result)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Attempt {
    Missed,
    Expired,
    Presented,
}

fn after_acquire(
    expires: Option<Instant>,
    acquired: Instant,
    present: impl FnOnce() -> Result<()>,
) -> Result<Attempt> {
    if expires.is_some_and(|end| acquired >= end) {
        return Ok(Attempt::Expired);
    }
    present()?;
    Ok(Attempt::Presented)
}

/// Sleep until `deadline` (no-op when it passed): the simple pacing baseline.
fn sleep_until(deadline: Instant) {
    let now = Instant::now();
    if deadline > now {
        std::thread::sleep(deadline - now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::mode_override;
    use wgpu::PresentMode::{Fifo, Immediate, Mailbox};

    #[test]
    fn delayed_successful_acquire_skips_the_generated_image_only() -> Result<()> {
        let end = Instant::now();
        let acquired = end + std::time::Duration::from_millis(1);
        let mut shown = Vec::new();
        let generated = after_acquire(Some(end), acquired, || {
            shown.push("generated");
            Ok(())
        })?;
        let real = after_acquire(None, acquired, || {
            shown.push("real");
            Ok(())
        })?;
        assert_eq!(generated, Attempt::Expired);
        assert_eq!(real, Attempt::Presented);
        assert_eq!(shown, ["real"]);
        Ok(())
    }

    #[test]
    fn runtime_changes_respect_the_window_override_and_available_modes() {
        for (value, expected) in [
            (None, Immediate),
            (Some("  "), Immediate),
            (Some("vsync"), Fifo),
            (Some("mailbox"), Mailbox),
        ] {
            let forced = mode_override(value).unwrap();
            let mode = ModeSelection::new(forced);
            let change = mode.change(PresentModeSetting::Immediate);
            assert_eq!(change.is_some(), expected == Immediate);
            let selected = change.unwrap_or(mode.requested);
            let available = [Fifo, Mailbox, Immediate];
            assert_eq!(selected.supported(&available), expected);
            assert_eq!(selected.supported(&[Fifo]), Fifo);
            assert_eq!(mode.change(PresentModeSetting::Fifo), None);
        }
    }
}
