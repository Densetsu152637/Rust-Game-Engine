//! What crosses between the two threads, and the one order in which a presenter works
//! through a packet. A presenter without a GPU (the tests) runs the same order.
use crate::{
    GpuRenderer,
    runner::timing::{PresentEnd, PresentSample},
};
use anyhow::Result;
use engine_core::{RenderJob, bevy_ecs::world::World};
use engine_project::{
    Runtime,
    lights::{LightingControl, LightingStatus},
    particles::ParticleFrame,
    post::{PostControl, PostStatus},
    raytracing::{RayTracingControl, RayTracingReport},
    rendering3d::{
        FrameGenerationControl, FrameGenerationStatus, RenderPipelineControl, RenderPipelineStatus,
        SceneRenderFrame, UpscalerControl, UpscalerStatus,
    },
};

/// Where a frame's render world comes from. It is lent with the packet and comes back with
/// [`Returned`], also when the presentation fails.
#[derive(Default)]
pub(in crate::runner) enum FrameWorld {
    /// The packet draws nothing.
    #[default]
    None,
    /// The last tick's Render stage, which the packet runs unless it already ran.
    Job(Box<RenderJob>),
    /// The world itself, taken out of an app that has no job lent: before the first tick.
    /// It must be put back before anything is extracted.
    Taken(Box<World>),
}

impl FrameWorld {
    fn world(&self) -> Option<&World> {
        match self {
            Self::None => None,
            Self::Job(job) => Some(job.render_world()),
            Self::Taken(world) => Some(world),
        }
    }
}

/// Everything a presentation needs, owned. Moving it to the render thread is the hand-over.
#[derive(Default)]
pub(in crate::runner) struct Packet {
    /// Replaces the surface the last packet reported lost. The main thread creates it.
    pub(in crate::runner) surface: Option<wgpu::Surface<'static>>,
    /// The newest window size since the last packet; a zero side suspends.
    pub(in crate::runner) resize: Option<[u32; 2]>,
    /// One frame per tick since the last packet, in tick order.
    pub(in crate::runner) particles: Vec<ParticleFrame>,
    /// Discard the temporal history before drawing.
    pub(in crate::runner) reset_history: bool,
    pub(in crate::runner) world: FrameWorld,
    /// The frame to draw; `None` only simulates the particles and applies the changes above.
    pub(in crate::runner) scene: Option<SceneRenderFrame>,
    /// Presentation preference captured with the scene on the main thread.
    pub(in crate::runner) present_mode: crate::PresentModeSetting,
    /// The frame index to measure, with frame timing on.
    pub(in crate::runner) timed: Option<u64>,
}

// The hand-over relies on it. A borrow or an `Rc` in a packet fails here, by name.
const _: () = {
    const fn crosses_threads<T: Send + 'static>() {}
    crosses_threads::<Packet>();
    crosses_threads::<Returned>();
};

impl Packet {
    /// Whether the render thread has nothing to do for it.
    pub(in crate::runner) fn is_empty(&self) -> bool {
        self.surface.is_none()
            && self.resize.is_none()
            && self.particles.is_empty()
            && !self.reset_history
            && self.scene.is_none()
    }
}

/// The answer to one [`Packet`].
pub(in crate::runner) struct Returned {
    /// The packet's render world, whatever `outcome` is.
    pub(in crate::runner) world: FrameWorld,
    /// `None` when the packet had no scene, or its Render stage failed: the job has the error.
    pub(in crate::runner) outcome: Result<Option<Presented>>,
}

/// How a draw went.
#[derive(Default)]
pub(in crate::runner) struct Presented {
    /// An image reached the screen.
    pub(in crate::runner) shown: bool,
    /// The surface is lost: the next packet must bring a new one.
    pub(in crate::runner) surface_lost: bool,
    /// The renderer's statuses after a shown frame.
    pub(in crate::runner) statuses: Option<Statuses>,
    /// Set for a shown frame that was timed.
    pub(in crate::runner) sample: Option<PresentSample>,
}

/// The renderer side of a packet. Built, used and dropped on the render thread; it need not
/// be `Send`.
pub(in crate::runner) trait Presenter: 'static {
    fn replace_surface(&mut self, surface: wgpu::Surface<'static>) -> Result<()>;
    fn resize(&mut self, width: u32, height: u32) -> Result<()>;
    fn advance_particles(&mut self, frame: &ParticleFrame) -> Result<()>;
    fn reset_history(&mut self);
    /// Draw and present `scene`. `timed` is the index to measure it under.
    fn present(
        &mut self,
        scene: &SceneRenderFrame,
        world: Option<&World>,
        mode: crate::PresentModeSetting,
        timed: Option<u64>,
    ) -> Result<Presented>;
    /// Wait for the GPU before the presenter is dropped.
    fn finish(&mut self) -> Result<Option<PresentEnd>>;
}

/// Work through `packet`: what each step may assume was done before it is the order here.
pub(super) fn present(presenter: &mut impl Presenter, packet: Packet) -> Returned {
    let mut world = packet.world;
    let outcome = (|| -> Result<Option<Presented>> {
        if let Some(surface) = packet.surface {
            presenter.replace_surface(surface)?;
        }
        if let Some([width, height]) = packet.resize {
            presenter.resize(width, height)?;
        }
        for frame in &packet.particles {
            presenter.advance_particles(frame)?;
        }
        if let FrameWorld::Job(job) = &mut world
            && !job.run()
        {
            return Ok(None);
        }
        if packet.reset_history {
            presenter.reset_history();
        }
        let Some(scene) = &packet.scene else {
            return Ok(None);
        };
        presenter
            .present(scene, world.world(), packet.present_mode, packet.timed)
            .map(Some)
    })();
    Returned { world, outcome }
}

/// The renderer's statuses that native callbacks and reports read.
pub(in crate::runner) struct Statuses {
    upscaler: UpscalerStatus,
    frame_generation: FrameGenerationStatus,
    pipeline: RenderPipelineStatus,
    lighting: LightingStatus,
    post: PostStatus,
    ray_tracing: Option<RayTracingReport>,
}

impl Statuses {
    pub(in crate::runner) fn of(renderer: &GpuRenderer) -> Self {
        Self {
            upscaler: renderer.upscaler_status().clone(),
            frame_generation: renderer.frame_generation_status().clone(),
            pipeline: renderer.pipeline_status().clone(),
            lighting: renderer.lighting_status().clone(),
            post: renderer.post_status().clone(),
            ray_tracing: renderer.ray_tracing_status().cloned(),
        }
    }

    /// Make the statuses visible to native callbacks and reports.
    pub(in crate::runner) fn publish(self, runtime: &mut Runtime) {
        let world = runtime.app_mut().world_mut();
        if let Some(mut control) = world.get_resource_mut::<UpscalerControl>() {
            control.status = self.upscaler;
        }
        if let Some(mut control) = world.get_resource_mut::<FrameGenerationControl>() {
            control.status = self.frame_generation;
        }
        if let Some(mut control) = world.get_resource_mut::<RenderPipelineControl>() {
            control.status = self.pipeline;
        }
        if let Some(mut control) = world.get_resource_mut::<LightingControl>() {
            control.status = self.lighting;
        }
        if let Some(mut control) = world.get_resource_mut::<PostControl>() {
            control.status = self.post;
        }
        if let Some(mut control) = world.get_resource_mut::<RayTracingControl>() {
            control.status = self.ray_tracing;
        }
    }
}
