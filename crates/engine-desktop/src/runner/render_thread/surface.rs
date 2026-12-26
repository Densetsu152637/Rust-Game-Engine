//! The presenter of a window: the renderer and the swapchain on the render thread.
use super::{Presented, Presenter, Statuses};
use crate::{
    GpuContext, GpuRenderer, PipelineFeatures,
    runner::timing::{PresentEnd, PresentSample},
    window::{RendererParts, SurfaceOwner, Swapchain},
};
use anyhow::Result;
use engine_core::bevy_ecs::world::World;
use engine_project::{particles::ParticleFrame, rendering3d::SceneRenderFrame};
use std::{sync::Arc, time::Instant};
use winit::window::Window;

/// The window as the render thread may use it. On Windows and macOS it may not at all: most
/// window calls there wait for the main thread, which may be waiting for this thread.
/// `pre_present_notify` does nothing on both, so leaving it out loses nothing. On Linux it
/// does not wait, and on Wayland it requests the frame callback that paces redraws, so it
/// stays right before the present.
pub(in crate::runner) struct RenderThreadWindow {
    #[cfg(target_os = "linux")]
    window: Arc<Window>,
}

impl RenderThreadWindow {
    #[cfg(target_os = "linux")]
    pub(in crate::runner) fn new(window: &Arc<Window>) -> Self {
        Self {
            window: Arc::clone(window),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(in crate::runner) fn new(_window: &Arc<Window>) -> Self {
        Self {}
    }
}

impl SurfaceOwner for RenderThreadWindow {
    fn pre_present(&self) {
        #[cfg(target_os = "linux")]
        self.window.pre_present_notify();
    }

    /// macOS gives window handles to the main thread only, so on every platform that thread
    /// creates the new surface.
    fn recreate(&self, _gpu: &GpuContext) -> crate::error::Result<Option<wgpu::Surface<'static>>> {
        Ok(None)
    }
}

/// See the [module](self).
pub(in crate::runner) struct SurfacePresenter {
    renderer: GpuRenderer,
    swapchain: Swapchain,
    window: RenderThreadWindow,
}

impl SurfacePresenter {
    /// Build the renderer with `features` on the calling thread, the render thread.
    ///
    /// # Errors
    ///
    /// Returns an error if building the renderer or adding a feature fails.
    pub(in crate::runner) fn build(
        parts: RendererParts,
        features: PipelineFeatures,
        window: RenderThreadWindow,
    ) -> Result<Self> {
        let (mut renderer, swapchain) = parts.build()?;
        renderer.set_features(features)?;
        Ok(Self {
            renderer,
            swapchain,
            window,
        })
    }
}

impl Presenter for SurfacePresenter {
    fn replace_surface(&mut self, surface: wgpu::Surface<'static>) -> Result<()> {
        Ok(self
            .swapchain
            .replace_surface(&self.renderer.gpu, surface)?)
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        Ok(self.swapchain.resize(&mut self.renderer, width, height)?)
    }

    fn advance_particles(&mut self, frame: &ParticleFrame) -> Result<()> {
        self.renderer.advance_particles(frame)?;
        Ok(())
    }

    fn reset_history(&mut self) {
        self.renderer.reset_temporal_history();
    }

    fn present(
        &mut self,
        scene: &SceneRenderFrame,
        world: Option<&World>,
        mode: crate::PresentModeSetting,
        timed: Option<u64>,
    ) -> Result<Presented> {
        self.swapchain.set_present_mode(&self.renderer.gpu, mode)?;
        if let Some(frame) = timed {
            if self.swapchain.timing_mut().is_none() {
                self.swapchain.enable_timing(&self.renderer.gpu);
            }
            if let Some(timing) = self.swapchain.timing_mut() {
                timing.begin_frame(frame);
            }
        }
        let started = Instant::now();
        let shown = self
            .swapchain
            .present_scene(&mut self.renderer, &self.window, scene, world)?
            .is_some();
        let finished = Instant::now();
        Ok(Presented {
            shown,
            surface_lost: self.swapchain.is_lost(),
            statuses: shown.then(|| Statuses::of(&self.renderer)),
            sample: (shown && timed.is_some()).then(|| self.sample(started, finished)),
        })
    }

    fn finish(&mut self) -> Result<Option<PresentEnd>> {
        self.renderer.gpu.wait_idle()?;
        // The wait delivered the last GPU times.
        Ok(Some(PresentEnd::of(&self.renderer, &mut self.swapchain)))
    }
}

impl SurfacePresenter {
    fn sample(&mut self, started: Instant, finished: Instant) -> PresentSample {
        let mut sample = PresentSample {
            started,
            finished,
            acquire: std::time::Duration::ZERO,
            gpu: Vec::new(),
        };
        if let Some(timing) = self.swapchain.timing_mut() {
            sample.acquire = timing.acquire();
            if let Some(timer) = &mut timing.gpu {
                timer.drain(|frame, elapsed| sample.gpu.push((frame, elapsed)));
            }
        }
        sample
    }
}
