//! Where frames are presented: in place on the main thread, or on the render thread.
use crate::{
    PipelineFeatures, WindowSurface,
    runner::{
        render_thread::{
            FrameWorld, Limits, Packet, RenderThread, RenderThreadWindow, Returned,
            SurfacePresenter,
        },
        timing::PresentEnd,
    },
    window::RendererParts,
};
use anyhow::{Context, Result};
use engine_core::{EngineApp, RenderJob, RuntimeControl};
use engine_project::rendering3d::SceneRenderFrame;
use std::sync::Arc;
use winit::window::Window;

/// The window and its presentation. In pipelined mode there is no renderer on this side, so
/// code that needs one does not compile against it.
pub(super) enum Host {
    /// [`RunOptions::pipelined`](crate::RunOptions::pipelined) is off.
    InPlace(Box<WindowSurface>),
    Pipelined(Box<PipelinedHost>),
}

impl Host {
    /// The window; `None` only in tests, which drive a pipelined loop without one.
    pub(super) fn window(&self) -> Option<&Arc<Window>> {
        match self {
            Self::InPlace(host) => Some(&host.window),
            Self::Pipelined(host) => host.native.as_ref().map(|native| &native.window),
        }
    }

    /// Whether a zero side keeps anything from being presented.
    pub(super) fn is_suspended(&self) -> bool {
        match self {
            Self::InPlace(host) => host.is_suspended(),
            Self::Pipelined(host) => host.suspended,
        }
    }

    /// Follow the window's size. Pipelined, it travels with the next packet, and so does its
    /// error.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`WindowSurface::resize`] when presenting in place.
    pub(super) fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        match self {
            Self::InPlace(host) => host.resize(width, height)?,
            Self::Pipelined(host) => {
                host.suspended = width == 0 || height == 0;
                host.pending.resize = Some([width, height]);
            }
        }
        Ok(())
    }

    /// Discard the temporal history before the next frame.
    pub(super) fn reset_temporal_history(&mut self) {
        match self {
            Self::InPlace(host) => host.renderer.reset_temporal_history(),
            Self::Pipelined(host) => host.pending.reset_history = true,
        }
    }

    /// Wait for the GPU at the end of a run, after the runtime stopped. A render thread also
    /// drops the renderer and the surface and ends; one that is already lost is not waited for
    /// again. The second value, collected when frames were `timed`, is `None` when there is
    /// nothing to report.
    pub(super) fn finish(&mut self, timed: bool) -> (Result<()>, Option<PresentEnd>) {
        match self {
            Self::InPlace(host) => {
                let idle = host.renderer.gpu.wait_idle().map_err(anyhow::Error::from);
                // The wait above delivered the last GPU times.
                let end = timed.then(|| PresentEnd::of(&host.renderer, &mut host.swapchain));
                (idle, end)
            }
            Self::Pipelined(host) => match host.thread.finish() {
                Ok(end) => (Ok(()), end),
                Err(error) => (Err(error), None),
            },
        }
    }
}

/// What a lost surface is recreated from, on the main thread.
struct Native {
    window: Arc<Window>,
    instance: wgpu::Instance,
}

/// The main thread's side of a pipelined window.
pub(super) struct PipelinedHost {
    native: Option<Native>,
    thread: RenderThread,
    /// What the next packet will carry besides its scene and render world.
    pub(super) pending: Packet,
    suspended: bool,
    /// The render thread reported its surface lost and got no new one yet.
    pub(super) surface_lost: bool,
    /// The last tick's job while this thread has it. It stays lent, and goes with every packet,
    /// until the next extraction.
    pub(super) job: Option<Box<RenderJob>>,
}

impl PipelinedHost {
    /// Move `parts` to a new render thread and build the renderer there.
    ///
    /// # Errors
    ///
    /// Returns an error if the thread cannot be started or building the renderer fails.
    pub(super) fn open(
        window: Arc<Window>,
        parts: RendererParts,
        features: PipelineFeatures,
    ) -> Result<Self> {
        let native = Native {
            instance: parts.instance().clone(),
            window,
        };
        let owner = RenderThreadWindow::new(&native.window);
        let size = native.window.inner_size();
        let thread = RenderThread::start(Limits::default(), move || {
            SurfacePresenter::build(parts, features, owner)
        })?;
        let mut host = Self::new(thread);
        host.native = Some(native);
        host.suspended = size.width == 0 || size.height == 0;
        Ok(host)
    }

    /// A host without a window around a started render thread.
    pub(super) fn new(thread: RenderThread) -> Self {
        Self {
            native: None,
            thread,
            pending: Packet::default(),
            suspended: false,
            surface_lost: false,
            job: None,
        }
    }

    /// Send what is pending, with `scene` when a frame is to be drawn. The scene draws with the
    /// render world of the held job, or of `app` itself while no job was ever lent.
    ///
    /// # Errors
    ///
    /// Returns an error if a lost surface cannot be recreated, or the render thread is gone or
    /// still has the previous packet.
    pub(super) fn send(
        &mut self,
        app: &mut EngineApp,
        scene: Option<SceneRenderFrame>,
        timed: Option<u64>,
    ) -> Result<()> {
        if std::mem::take(&mut self.surface_lost) {
            self.pending.surface = self.recreate_surface()?;
        }
        let mut packet = std::mem::take(&mut self.pending);
        if scene.is_some() {
            packet.present_mode = crate::PresentModeSetting::from_world(app.world());
            packet.world = match self.job.take() {
                Some(job) => FrameWorld::Job(job),
                None => FrameWorld::Taken(Box::new(std::mem::take(app.render_world_mut()))),
            };
        }
        packet.scene = scene;
        packet.timed = timed;
        self.thread.send(packet)
    }

    /// The sync point: take back what the render thread has, and with it the render world.
    /// `None` when it has nothing or is lost.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`RenderThread::wait`]; the job or world it had is lost then.
    pub(super) fn wait(&mut self, app: &mut EngineApp) -> Result<Option<Returned>> {
        let Some(mut returned) = self.thread.wait()? else {
            return Ok(None);
        };
        match std::mem::take(&mut returned.world) {
            FrameWorld::None => {}
            FrameWorld::Job(job) => self.job = Some(job),
            FrameWorld::Taken(world) => *app.render_world_mut() = *world,
        }
        Ok(Some(returned))
    }

    /// Whether the held job ran and its Render stage failed or asked to stop, which the app
    /// must learn at once rather than at the next extraction.
    pub(super) fn job_needs_attention(&mut self) -> bool {
        self.job.as_mut().is_some_and(|job| {
            job.has_run()
                && (!job.run()
                    || job
                        .render_world()
                        .get_resource::<RuntimeControl>()
                        .is_some_and(RuntimeControl::stop_requested))
        })
    }

    /// A new surface for the window, created on this thread.
    ///
    /// # Errors
    ///
    /// Returns an error if the surface cannot be created.
    fn recreate_surface(&self) -> Result<Option<wgpu::Surface<'static>>> {
        self.native
            .as_ref()
            .map(|native| native.instance.create_surface(native.window.clone()))
            .transpose()
            .context("recreating lost surface")
    }
}
