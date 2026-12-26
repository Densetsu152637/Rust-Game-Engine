//! The winit callbacks of the windowed runner: surface creation, window events
//! and redraw scheduling.
use super::{
    DesktopRunner,
    host::{Host, PipelinedHost},
};
use crate::{
    DlssConfig, DlssRequest, GpuRequirements, RenderLimits, WgpuOptions, WindowSurface,
    accessibility::AccessBridge,
    input::{Gamepads, window_input},
    runner::{render_thread::Statuses, shutdown::stop_requested},
    window::RendererParts,
};
use anyhow::{Context, Result};
use engine_core::bevy_ecs::prelude::Resource;
use engine_project::{rendering3d::SceneRenderFrame, ui_tree::GameUi};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow},
    window::{Window, WindowId},
};

/// Shortest wait, in seconds, between simulation steps while nothing is shown.
const MIN_IDLE_WAIT: f64 = 0.001;

impl DesktopRunner {
    /// Create the window with its presentation, present the first frame while it is hidden, and
    /// show it.
    fn open_window(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        crate::install_default_ui_features(self.runtime.app_mut())?;
        let frame = self.runtime.extract_scene_frame()?;
        let [width, height] = frame.sprites.camera.logical_size;
        let window = Arc::new(
            event_loop
                .create_window(
                    Window::default_attributes()
                        .with_title(self.runtime.project().name.clone())
                        .with_inner_size(LogicalSize::new(width as f64 * 2.0, height as f64 * 2.0))
                        .with_visible(false),
                )
                .context("creating desktop window")?,
        );
        // The AccessKit adapter must exist before the window is first shown.
        self.access = Some(AccessBridge::new(event_loop, &window));
        let in_place = self.open_surface(window, &frame)?;
        // Re-extract after readiness so the first presented frame can use SDF.
        let mut frame = self.runtime.extract_scene_frame()?;
        self.history.record(
            frame.sprites.clone(),
            self.runtime.scene_revision(),
            self.runtime.app().world(),
        )?;
        self.history
            .present(&mut frame, 1.0, self.runtime.app_mut().render_world_mut());
        // Failure to initialize the controller service is propagated. A
        // service with no connected gamepad is valid and still polls hotplug.
        self.gamepads = Some(Gamepads::new()?);
        #[cfg(feature = "system-clipboard")]
        if let Some(clipboard) = crate::input::clipboard::system_clipboard() {
            self.runtime
                .app_mut()
                .world_mut()
                .resource_mut::<GameUi>()
                .set_clipboard(clipboard);
        }
        match in_place {
            Some(mut host) => {
                let mode = crate::PresentModeSetting::from_world(self.runtime.app().world());
                host.set_present_mode(mode)?;
                host.present_scene(&frame, Some(self.runtime.app().render_world()))?;
                Statuses::of(&host.renderer).publish(&mut self.runtime);
                self.timing.attach(&mut host);
                self.surface = Some(Host::InPlace(host));
            }
            None => self.present_first_frame(frame)?,
        }
        self.scene_revision = self.runtime.scene_revision();
        if let Some(window) = self.surface.as_ref().and_then(Host::window) {
            window.set_visible(true);
            window.request_redraw();
        }
        // Tick zero is the first frame to blend from. Startup time (device
        // creation, shader compilation) is not simulated.
        self.pacer.reset();
        self.last_frame = Instant::now();
        Ok(())
    }

    /// Open the surface and device of `window`, for `frame`, and build the renderer. Pipelined,
    /// the host is installed at once, so that ending the run after any later failure waits for
    /// the render thread; in place it is returned, to be installed after its first present.
    fn open_surface(
        &mut self,
        window: Arc<Window>,
        frame: &SceneRenderFrame,
    ) -> Result<Option<Box<WindowSurface>>> {
        let mut requirements: GpuRequirements = self.take_resource();
        self.timing.request_features(&mut requirements)?;
        let dlss: DlssConfig = self.take_resource();
        // NGX extensions must be requested at device creation.
        let request = DlssRequest::for_frame(frame, &dlss);
        let limits = RenderLimits::default();
        let options = WgpuOptions {
            backends: self.backends,
            requirements,
            ..Default::default()
        };
        let frame = Some(frame);
        if self.options.pipelined {
            let parts = pollster::block_on(RendererParts::request(
                &window, limits, options, &dlss, request, frame,
            ))?;
            let host = PipelinedHost::open(window, parts, self.take_resource())?;
            self.surface = Some(Host::Pipelined(Box::new(host)));
            return Ok(None);
        }
        let mut host = pollster::block_on(WindowSurface::with_ray_tracing(
            window, limits, options, &dlss, request, frame,
        ))?;
        host.renderer.set_features(self.take_resource())?;
        Ok(Some(Box::new(host)))
    }

    /// Take a host setting out of the world, or its default.
    fn take_resource<T: Resource + Default>(&mut self) -> T {
        self.runtime
            .app_mut()
            .world_mut()
            .remove_resource::<T>()
            .unwrap_or_default()
    }
}

impl ApplicationHandler for DesktopRunner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(host) = &mut self.surface {
            let size = host.window().map(|window| window.inner_size());
            // Time spent suspended is not simulated, and no game frames were
            // rendered: temporal history (SR and frame generation) restarts.
            host.reset_temporal_history();
            if let Some(size) = size
                && let Err(error) = host.resize(size.width, size.height)
            {
                self.fail(event_loop, error);
            }
            self.present_skipped = false;
            self.history.reset_motion();
            self.pacer.reset();
            self.timing.skipped();
            self.last_frame = Instant::now();
            return;
        }
        if let Err(error) = self.open_window(event_loop) {
            self.fail(event_loop, error);
        }
    }
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.pointer.current = false;
        self.raw.focused = false;
        self.raw.down.clear();
        self.latch.clear();
        self.mapper.sample(&self.raw);
        if let Some(host) = &mut self.surface
            && let Err(error) = host.resize(0, 0)
        {
            self.fail(event_loop, error);
        }
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let window = self.surface.as_ref().and_then(Host::window);
        if window.is_none_or(|window| window.id() != id) {
            return;
        }
        // A press that ends before the next tick must still reach it.
        let before = matches!(
            event,
            WindowEvent::KeyboardInput {
                event: winit::event::KeyEvent {
                    state: ElementState::Pressed,
                    ..
                },
                ..
            } | WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            }
        )
        .then(|| self.raw.down.clone());
        if let Some(access) = &mut self.access
            && let Some(window) = self.surface.as_ref().and_then(Host::window)
        {
            access.handle(window, &event);
        }
        window_input(&mut self.raw, &event, &mut self.pointer);
        self.text.handle(
            &event,
            &mut self.runtime.app_mut().world_mut().resource_mut::<GameUi>(),
        );
        if let Some(before) = before {
            self.latch.note_presses(&before, &self.raw.down);
            if self.timing.is_on() && !self.raw.down.is_subset(&before) {
                self.timing.input_arrived();
            }
        }
        if matches!(event, WindowEvent::Focused(false)) {
            // Preserve focus loss even if focus returns before a fixed tick.
            // The mapper then suppresses keys held during reactivation.
            self.latch.clear();
            self.mapper.sample(&self.raw);
        }
        let result = match event {
            WindowEvent::Occluded(occluded) => {
                self.history.reset_motion();
                self.occluded = occluded;
                Ok(())
            }
            WindowEvent::CloseRequested => {
                event_loop.exit();
                Ok(())
            }
            WindowEvent::Resized(size) => {
                if size.width == 0
                    || size.height == 0
                    || self.surface.as_ref().is_some_and(Host::is_suspended)
                {
                    self.history.reset_motion();
                }
                self.present_skipped = false;
                #[allow(clippy::unwrap_used)] // Invariant: else returned above.
                let host = self.surface.as_mut().unwrap();
                host.resize(size.width, size.height)
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                #[allow(clippy::unwrap_used)] // Invariant: else returned above.
                let host = self.surface.as_mut().unwrap();
                match host.window().map(|window| window.inner_size()) {
                    Some(size) => host.resize(size.width, size.height),
                    None => Ok(()),
                }
            }
            WindowEvent::RedrawRequested => self.redraw(event_loop),
            _ => Ok(()),
        };
        if let Err(error) = result {
            self.fail(event_loop, error);
        }
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if stop_requested(&self.runtime, &self.options) {
            event_loop.exit();
            return;
        }
        let Some(host) = &self.surface else {
            return;
        };
        if !host.is_suspended() && !self.occluded && !self.present_skipped {
            // Present as fast as the display takes frames: every redraw
            // acquires a swapchain image, which blocks on the present mode
            // (vsync by default), so this follows the refresh rate rather than
            // spinning.
            if let Some(window) = host.window() {
                window.request_redraw();
            }
            event_loop.set_control_flow(ControlFlow::Poll);
            return;
        }
        // Nothing can be shown (minimized, occluded, no image to acquire):
        // keep the simulation ticking in real time without redraws and wait for
        // the next tick instead of spinning.
        let due = self.last_frame
            + Duration::from_secs_f64(self.pacer.until_next_tick().max(MIN_IDLE_WAIT));
        if Instant::now() >= due
            && let Err(error) = self.redraw(event_loop)
        {
            self.fail(event_loop, error);
            return;
        }
        let due = self.last_frame
            + Duration::from_secs_f64(self.pacer.until_next_tick().max(MIN_IDLE_WAIT));
        event_loop.set_control_flow(ControlFlow::WaitUntil(due));
    }
}
