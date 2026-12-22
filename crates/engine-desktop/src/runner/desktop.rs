//! The windowed runner: the winit event loop, fixed ticks and presentation.
use super::{
    FIXED_DELTA, RunOptions, RunReport,
    shutdown::{ServiceSet, combine, stop_after_error, stop_requested},
    timing::FrameTiming,
};
use crate::{
    CameraView, FrameHistory, FramePacer, WgpuBackends, WindowSurface,
    accessibility::AccessBridge,
    input::{Gamepads, PressLatch, TextBridge, sample_tick},
};
use anyhow::{Context, Result, ensure};
use engine_audio::AudioEngine;
use engine_project::{
    EventTrace, Runtime,
    input::{ActionMapper, RawInput},
    remap_ui::RawInputTokens,
    rendering3d::{FrameGenerationControl, RenderPipelineControl, UpscalerControl},
    runtime::InputSettings,
    ui_tree::GameUi,
};
use std::{collections::BTreeSet, time::Instant};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};

mod events;

/// Run the windowed generation until the event loop exits, then stop the runtime,
/// wait for the GPU and end the host services. The runtime is already started.
pub(super) fn run_windowed(
    mut runtime: Runtime,
    options: RunOptions,
    backends: WgpuBackends,
    services: ServiceSet,
    audio: AudioEngine,
    mapper: ActionMapper,
) -> Result<RunReport> {
    let timing = match FrameTiming::from_environment() {
        Ok(timing) => timing,
        Err(error) => return Err(stop_after_error(&mut runtime, error)),
    };
    let event_loop = match EventLoop::new() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            return Err(stop_after_error(
                &mut runtime,
                anyhow::Error::from(error).context("creating main-thread event loop"),
            ));
        }
    };
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = DesktopRunner {
        runtime,
        audio,
        options,
        backends,
        services,
        surface: None,
        mapper,
        raw: RawInput::default(),
        pointer: [0.0; 2],
        gamepads: None,
        occluded: false,
        present_skipped: false,
        previous: BTreeSet::new(),
        latch: PressLatch::default(),
        text: TextBridge::default(),
        access: None,
        pacer: FramePacer::new(FIXED_DELTA),
        history: FrameHistory::default(),
        last_frame: Instant::now(),
        ticks: 0,
        presented_frames: 0,
        scene_revision: 0,
        error: None,
        event_trace: EventTrace::default(),
        timing,
    };
    let event_result = event_loop.run_app(&mut app).context("desktop event loop");
    // Stopping shuts the acoustics service down and drops its status, so the
    // report keeps the status of the last tick.
    let acoustics = app.runtime.acoustics_status();
    let cleanup = app.runtime.stop().map_err(anyhow::Error::from);
    let audio_error = app.audio.device_error();
    app.audio.shutdown();
    let gpu_cleanup = app.surface.as_ref().map_or(Ok(()), |host| {
        host.renderer.gpu.wait_idle().map_err(anyhow::Error::from)
    });
    // The wait above delivered the last GPU times.
    let timing = app.timing.finish(app.surface.as_mut());
    app.services.finish();
    combine(
        app.error.take().map_or(event_result, Err),
        combine(
            combine(combine(cleanup, gpu_cleanup), timing),
            audio_error.map_or(Ok(()), |e| Err(e.into())),
        ),
    )?;
    Ok(RunReport {
        event_trace: app.event_trace,
        profile: app.runtime.app().profile(),
        ticks: app.ticks,
        fixed_delta: FIXED_DELTA,
        scene: {
            let mut scene = app.runtime.try_snapshot()?;
            scene.acoustics = acoustics;
            scene
        },
        presented_frames: app.presented_frames,
    })
}

/// Make the renderer's upscaler status visible to native callbacks and reports.
fn publish_upscaler_status(runtime: &mut Runtime, renderer: &crate::GpuRenderer) {
    let world = runtime.app_mut().world_mut();
    if let Some(mut control) = world.get_resource_mut::<UpscalerControl>() {
        control.status = renderer.upscaler_status().clone();
    }
    if let Some(mut control) = world.get_resource_mut::<FrameGenerationControl>() {
        control.status = renderer.frame_generation_status().clone();
    }
    if let Some(mut control) = world.get_resource_mut::<RenderPipelineControl>() {
        control.status = renderer.pipeline_status().clone();
    }
    if let Some(mut control) = world.get_resource_mut::<engine_project::lights::LightingControl>() {
        control.status = renderer.lighting_status().clone();
    }
    if let Some(mut control) = world.get_resource_mut::<engine_project::post::PostControl>() {
        control.status = renderer.post_status().clone();
    }
    if let Some(mut control) =
        world.get_resource_mut::<engine_project::raytracing::RayTracingControl>()
    {
        control.status = renderer.ray_tracing_status().cloned();
    }
}

struct DesktopRunner {
    event_trace: EventTrace,
    runtime: Runtime,
    audio: AudioEngine,
    options: RunOptions,
    backends: WgpuBackends,
    services: ServiceSet,
    surface: Option<WindowSurface>,
    mapper: ActionMapper,
    raw: RawInput,
    pointer: [f32; 2],
    gamepads: Option<Gamepads>,
    occluded: bool,
    /// The last present produced no image (surface occluded, lost, timed out
    /// or zero-sized), so redraws must not be requested back to back.
    present_skipped: bool,
    previous: BTreeSet<String>,
    latch: PressLatch,
    /// Typed text and IME forwarding into the game UI.
    text: TextBridge,
    /// Screen-reader bridge, created with the window.
    access: Option<AccessBridge>,
    pacer: FramePacer,
    /// The last two simulation frames, for presenting between them.
    history: FrameHistory,
    last_frame: Instant,
    ticks: u64,
    presented_frames: u64,
    /// Scene revision of the last presented frame; a change resets temporal history.
    scene_revision: u64,
    error: Option<anyhow::Error>,
    /// Per-frame timing, off unless its environment variable is set.
    timing: FrameTiming,
}
impl DesktopRunner {
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        self.error = Some(error);
        event_loop.exit();
    }
    fn redraw(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        if let Some(error) = self.audio.device_error() {
            return Err(error.into());
        }
        if stop_requested(&self.runtime, &self.options) || self.ticks >= self.options.ticks {
            event_loop.exit();
            return Ok(());
        }
        let Some(size) = self.surface.as_ref().map(|host| host.window.inner_size()) else {
            return Ok(());
        };
        // Bank the real time since the last redraw and run the fixed ticks it
        // buys: none on a fast display, several after a slow frame, never more
        // than the pacer's cap (a stall does not fast-forward the game).
        let now = Instant::now();
        let step = self
            .pacer
            .advance(now.duration_since(self.last_frame).as_secs_f64());
        self.last_frame = now;
        self.timing.begin_redraw();
        let run = u64::from(step.ticks).min(self.options.ticks - self.ticks);
        for index in 0..run {
            if stop_requested(&self.runtime, &self.options) {
                event_loop.exit();
                return Ok(());
            }
            let started = self.timing.clock();
            self.tick(size.width, size.height)?;
            self.timing.ticked(started);
            // Only the last two ticks of a frame can be presented, so only
            // they are extracted.
            if index + 2 == run {
                self.record_frame()?;
            }
        }
        if run > 0 {
            self.record_frame()?;
        }
        let finished = self.ticks >= self.options.ticks;
        // The final frame shows the final tick, not a blend toward it.
        let alpha = if finished { 1.0 } else { step.alpha };
        self.present_frame(alpha)?;
        if finished {
            event_loop.exit();
        }
        Ok(())
    }

    /// Present the scene with the sprites `alpha` of the way from the previous tick to
    /// the current one. Presents nothing while the window is occluded or not created.
    fn present_frame(&mut self, alpha: f64) -> Result<()> {
        let extracting = self.timing.clock();
        if !self.occluded
            && let (Some(host), Some(frame)) = (self.surface.as_mut(), self.history.frame_at(alpha))
        {
            let mut scene = self.runtime.extract_scene_frame()?;
            let mut overlay = frame.into_owned();
            if scene.camera3d.is_some() {
                let meshes: BTreeSet<_> = scene
                    .meshes
                    .iter()
                    .map(|draw| format!("mesh:{}", draw.id))
                    .collect();
                overlay.draws.retain(|draw| !meshes.contains(&draw.id));
            }
            scene.sprites = overlay;
            let revision = self.runtime.scene_revision();
            let world = self.runtime.app_mut().world_mut();
            let cut = world
                .get_resource_mut::<UpscalerControl>()
                .is_some_and(|mut control| std::mem::take(&mut control.reset_history))
                | world
                    .get_resource_mut::<FrameGenerationControl>()
                    .is_some_and(|mut control| std::mem::take(&mut control.reset_history));
            if cut || revision != self.scene_revision {
                host.renderer.reset_temporal_history();
                self.scene_revision = revision;
            }
            self.timing.extracted(extracting);
            let presenting = self.timing.begin_present(host);
            let shown = host
                .present_scene(&scene, Some(self.runtime.app().render_world()))?
                .is_some();
            self.timing.end_present(presenting, host, shown);
            if shown {
                publish_upscaler_status(&mut self.runtime, &host.renderer);
            }
            self.present_skipped = !shown;
            if shown {
                self.presented_frames += 1;
            }
        } else {
            self.timing.skipped();
        }
        Ok(())
    }

    /// Extract the frame for the tick just run into the presentation history. The history
    /// keeps only the sprite layer, so only that layer is extracted; the full scene frame
    /// (3D draws, lights, post-processing) is built once per presented frame.
    fn record_frame(&mut self) -> Result<()> {
        let started = self.timing.clock();
        let frame = self.runtime.extract_scene_sprites()?;
        self.history.push(frame, self.runtime.scene_revision());
        self.timing.extracted(started);
        Ok(())
    }

    /// Sample input and run one fixed simulation tick.
    fn tick(&mut self, width: u32, height: u32) -> Result<()> {
        if let Some(gamepads) = &mut self.gamepads {
            gamepads.sample(&mut self.raw);
        }
        let camera = CameraView::new(&self.runtime.extract_camera(), width, height)?;
        self.raw.pointer = camera.logical_pointer(self.pointer);
        if self.mapper.bindings() != self.runtime.bindings() {
            let validation = self.mapper.rebind(self.runtime.bindings().clone(), false);
            ensure!(
                validation.errors.is_empty(),
                "runtime input rebind rejected: {:?}",
                validation.errors
            );
        }
        self.mapper.set_deadzone(
            self.runtime
                .app()
                .world()
                .resource::<InputSettings>()
                .deadzone,
        )?;
        let no_input = BTreeSet::new();
        let injected = self.options.inputs.get(&self.ticks).unwrap_or(&no_input);
        let input = sample_tick(
            &mut self.mapper,
            &mut self.raw,
            &mut self.latch,
            injected,
            &mut self.previous,
        );
        self.timing.input_sampled();
        self.runtime
            .enqueue_scheduled_events(&self.options.events, self.ticks)?;
        // Raw key and button tokens, for the remap screen's "press a key" capture.
        self.runtime
            .app_mut()
            .world_mut()
            .insert_resource(RawInputTokens {
                down: self.raw.down.clone(),
            });
        for service in &mut self.services.0 {
            service.before_tick(&mut self.runtime, self.ticks);
        }
        self.runtime.tick(FIXED_DELTA as f32, input)?;
        // Particles simulate once per scene tick, here, and never from drawing.
        if let Some(host) = &mut self.surface {
            let particles = self.runtime.extract_particles()?;
            host.renderer.advance_particles(&particles)?;
        }
        if let Some(host) = &self.surface {
            let ui = self.runtime.app().world().resource::<GameUi>();
            self.text.sync(&host.window, ui, &camera);
            if let Some(access) = &mut self.access {
                let title = self.runtime.project().name.clone();
                access.sync(self.runtime.app_mut().world_mut(), &camera, &title);
            }
        }
        self.event_trace.capture(&self.runtime, self.ticks);
        self.ticks += 1;
        Ok(())
    }
}
