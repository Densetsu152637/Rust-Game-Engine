//! The winit callbacks of the windowed runner: surface creation, window events
//! and redraw scheduling.
use super::{DesktopRunner, publish_upscaler_status};
use crate::{
    DlssConfig, DlssRequest, GpuRequirements, PipelineFeatures, RenderLimits, WgpuOptions,
    WindowSurface,
    accessibility::AccessBridge,
    input::{Gamepads, window_input},
    runner::shutdown::stop_requested,
};
use anyhow::{Context, Result};
use engine_project::ui_tree::GameUi;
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

impl ApplicationHandler for DesktopRunner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.surface.is_some() {
            #[allow(clippy::unwrap_used)] // Invariant: `is_some` was checked.
            let host = self.surface.as_mut().unwrap();
            let size = host.window.inner_size();
            // Time spent suspended is not simulated, and no game frames were
            // rendered: temporal history (SR and frame generation) restarts.
            host.renderer.reset_temporal_history();
            if let Err(error) = host.resize(size.width, size.height) {
                self.fail(event_loop, error.into());
            }
            self.present_skipped = false;
            self.pacer.reset();
            self.timing.skipped();
            self.last_frame = Instant::now();
            return;
        }
        let result = (|| -> Result<()> {
            crate::install_default_ui_features(self.runtime.app_mut())?;
            let frame = self.runtime.extract_scene_frame()?;
            let [width, height] = frame.sprites.camera.logical_size;
            let window = Arc::new(
                event_loop
                    .create_window(
                        Window::default_attributes()
                            .with_title(self.runtime.project().name.clone())
                            .with_inner_size(LogicalSize::new(
                                width as f64 * 2.0,
                                height as f64 * 2.0,
                            ))
                            .with_visible(false),
                    )
                    .context("creating desktop window")?,
            );
            // The AccessKit adapter must exist before the window is first shown.
            self.access = Some(AccessBridge::new(event_loop, &window));
            let mut requirements = self
                .runtime
                .app_mut()
                .world_mut()
                .remove_resource::<GpuRequirements>()
                .unwrap_or_default();
            self.timing.request_features(&mut requirements)?;
            let dlss = self
                .runtime
                .app_mut()
                .world_mut()
                .remove_resource::<DlssConfig>()
                .unwrap_or_default();
            // NGX extensions must be requested at device creation.
            let request = DlssRequest::for_frame(&frame, &dlss);
            let mut host = pollster::block_on(WindowSurface::with_ray_tracing(
                window,
                RenderLimits::default(),
                WgpuOptions {
                    backends: self.backends,
                    requirements,
                    ..Default::default()
                },
                &dlss,
                request,
                Some(&frame),
            ))?;
            let features = self
                .runtime
                .app_mut()
                .world_mut()
                .remove_resource::<PipelineFeatures>()
                .unwrap_or_default();
            host.renderer.set_features(features)?;
            // Re-extract after readiness so the first presented frame can use SDF.
            let frame = self.runtime.extract_scene_frame()?;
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
            host.present_scene(&frame, Some(self.runtime.app().render_world()))?;
            publish_upscaler_status(&mut self.runtime, &host.renderer);
            self.scene_revision = self.runtime.scene_revision();
            host.window.set_visible(true);
            host.window.request_redraw();
            self.timing.attach(&mut host);
            self.surface = Some(host);
            // Tick zero is the first frame to blend from. Startup time (device
            // creation, shader compilation) is not simulated.
            self.history
                .push(frame.sprites, self.runtime.scene_revision());
            self.pacer.reset();
            self.last_frame = Instant::now();
            Ok(())
        })();
        if let Err(error) = result {
            self.fail(event_loop, error);
        }
    }
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.raw.focused = false;
        self.raw.down.clear();
        self.latch.clear();
        self.mapper.sample(&self.raw);
        if let Some(host) = &mut self.surface
            && let Err(error) = host.resize(0, 0)
        {
            self.fail(event_loop, error.into());
        }
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.surface.as_ref().is_none_or(|s| s.window.id() != id) {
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
        if let (Some(access), Some(host)) = (&mut self.access, &self.surface) {
            access.handle(&host.window, &event);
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
                self.occluded = occluded;
                Ok(())
            }
            WindowEvent::CloseRequested => {
                event_loop.exit();
                Ok(())
            }
            WindowEvent::Resized(size) => {
                self.present_skipped = false;
                #[allow(clippy::unwrap_used)] // Invariant: else returned above.
                let host = self.surface.as_mut().unwrap();
                host.resize(size.width, size.height)
                    .map_err(anyhow::Error::from)
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                #[allow(clippy::unwrap_used)] // Invariant: else returned above.
                let host = self.surface.as_mut().unwrap();
                let size = host.window.inner_size();
                host.resize(size.width, size.height)
                    .map_err(anyhow::Error::from)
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
            host.window.request_redraw();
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
