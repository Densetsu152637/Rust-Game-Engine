//! The windowed runner: the winit event loop, fixed ticks and presentation.
use super::{
    FIXED_DELTA, RunOptions, RunReport,
    render_thread::Statuses,
    shutdown::{ServiceSet, combine, stop_after_error, stop_requested},
    timing::FrameTiming,
};
use crate::{
    CameraView, FrameHistory, FramePacer, FrameStep, WgpuBackends,
    accessibility::AccessBridge,
    input::{Gamepads, PressLatch, TextBridge, WindowPointer, sample_tick},
};
use anyhow::{Context, Result, ensure};
use engine_audio::AudioEngine;
use engine_project::{
    EventTrace, Runtime,
    input::{ActionFrame, ActionMapper, RawInput},
    remap_ui::RawInputTokens,
    rendering3d::{FrameGenerationControl, SceneRenderFrame, UpscalerControl},
    runtime::InputSettings,
    ui_tree::GameUi,
};
use std::{collections::BTreeSet, time::Instant};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};

mod events;
mod host;
mod pipelined;
#[cfg(test)]
mod pipelined_tests;

use host::Host;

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
    let mut app = DesktopRunner::new(runtime, options, backends, services, audio, mapper);
    app.timing = timing;
    let event_result = event_loop.run_app(&mut app).context("desktop event loop");
    app.finish(event_result)
}

struct DesktopRunner {
    event_trace: EventTrace,
    runtime: Runtime,
    audio: AudioEngine,
    options: RunOptions,
    backends: WgpuBackends,
    services: ServiceSet,
    surface: Option<Host>,
    mapper: ActionMapper,
    raw: RawInput,
    pointer: WindowPointer,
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
    fn new(
        runtime: Runtime,
        options: RunOptions,
        backends: WgpuBackends,
        services: ServiceSet,
        audio: AudioEngine,
        mapper: ActionMapper,
    ) -> Self {
        Self {
            runtime,
            audio,
            options,
            backends,
            services,
            surface: None,
            mapper,
            raw: RawInput::default(),
            pointer: WindowPointer::default(),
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
            timing: FrameTiming::default(),
        }
    }
    /// End the run: take the last frame back from a render thread, stop the runtime, wait for
    /// the GPU and end the host services, whatever failed before.
    fn finish(mut self, event_result: Result<()>) -> Result<RunReport> {
        // Stopping shuts the acoustics service down and drops its status, so the
        // report keeps the status of the last tick.
        let acoustics = self.runtime.acoustics_status();
        let last_frame = self.take_back_last_frame();
        let cleanup = self.runtime.stop().map_err(anyhow::Error::from);
        let audio_error = self.audio.device_error();
        self.audio.shutdown();
        let timed = self.timing.is_on();
        let (gpu_cleanup, end) = match &mut self.surface {
            Some(host) => host.finish(timed),
            None => (Ok(()), None),
        };
        let timing = self.timing.finish(end);
        self.services.finish();
        let cleanup = combine(combine(last_frame, cleanup), gpu_cleanup);
        combine(
            self.error.take().map_or(event_result, Err),
            combine(
                combine(cleanup, timing),
                audio_error.map_or(Ok(()), |e| Err(e.into())),
            ),
        )?;
        Ok(RunReport {
            event_trace: self.event_trace,
            profile: self.runtime.app().profile(),
            ticks: self.ticks,
            fixed_delta: FIXED_DELTA,
            scene: {
                let mut scene = self.runtime.try_snapshot()?;
                scene.acoustics = acoustics;
                scene
            },
            presented_frames: self.presented_frames,
        })
    }
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        self.error = Some(error);
        event_loop.exit();
    }
    fn redraw(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let pipelined = matches!(self.surface, Some(Host::Pipelined(_)));
        if pipelined && self.error.is_some() {
            // The run is ending. Nothing may be sent to the render thread, which may be lost,
            // and no later error may replace the first.
            return Ok(());
        }
        self.runtime
            .app_mut()
            .world_mut()
            .get_resource_or_init::<crate::OutputSelection>()
            .service(&mut self.audio)?;
        if stop_requested(&self.runtime, &self.options) || self.ticks >= self.options.ticks {
            event_loop.exit();
            return Ok(());
        }
        let Some(size) = self
            .surface
            .as_ref()
            .and_then(Host::window)
            .map(|window| window.inner_size())
        else {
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
        let done = if pipelined {
            self.advance_pipelined(size.width, size.height, step)?
        } else {
            self.advance_in_place(size.width, size.height, step)?
        };
        if done {
            event_loop.exit();
        }
        Ok(())
    }

    /// Run the ticks of `step` and present once, all on this thread. Returns whether the run
    /// is over.
    fn advance_in_place(&mut self, width: u32, height: u32, step: FrameStep) -> Result<bool> {
        let run = u64::from(step.ticks).min(self.options.ticks - self.ticks);
        for index in 0..run {
            if stop_requested(&self.runtime, &self.options) {
                return Ok(true);
            }
            let started = self.timing.clock();
            self.tick(width, height)?;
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
        Ok(finished)
    }

    /// Present the scene with the sprites `alpha` of the way from the previous tick to
    /// the current one. Presents nothing while the window is occluded or not created.
    fn present_frame(&mut self, alpha: f64) -> Result<()> {
        let extracting = self.timing.clock();
        if !self.occluded
            && self.surface.is_some()
            && let Some((scene, cut)) = self.compose_scene(alpha)?
            && let Some(Host::InPlace(host)) = &mut self.surface
        {
            if cut {
                host.renderer.reset_temporal_history();
            }
            self.timing.extracted(extracting);
            let mode = crate::PresentModeSetting::from_world(self.runtime.app().world());
            host.set_present_mode(mode)?;
            let presenting = self.timing.begin_present(host);
            let shown = host
                .present_scene(&scene, Some(self.runtime.app().render_world()))?
                .is_some();
            self.timing.end_present(presenting, host, shown);
            if shown {
                Statuses::of(&host.renderer).publish(&mut self.runtime);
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

    /// The scene with the sprites `alpha` of the way from the previous tick to the current
    /// one, and whether the temporal history must be discarded before it is drawn. `None`
    /// before the first tick was recorded.
    fn compose_scene(&mut self, alpha: f64) -> Result<Option<(SceneRenderFrame, bool)>> {
        let revision = self.runtime.scene_revision();
        let world = self.runtime.app_mut().world_mut();
        let requested = world
            .get_resource_mut::<UpscalerControl>()
            .is_some_and(|mut control| std::mem::take(&mut control.reset_history))
            | world
                .get_resource_mut::<FrameGenerationControl>()
                .is_some_and(|mut control| std::mem::take(&mut control.reset_history));
        let cut = requested || revision != self.scene_revision;
        self.scene_revision = revision;
        if cut {
            self.history.reset_motion();
        }
        let Some(frame) = self.history.frame_at(alpha) else {
            return Ok(None);
        };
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
        let render_world = if let Some(Host::Pipelined(host)) = &mut self.surface
            && let Some(job) = &mut host.job
        {
            job.render_world_mut()
        } else {
            self.runtime.app_mut().render_world_mut()
        };
        self.history.present(&mut scene, alpha, render_world);
        Ok(Some((scene, cut)))
    }

    /// Record sprite draws and any opted-in translation tracks. The runner
    /// extracts meshes, lights and post-processing once per presented frame.
    fn record_frame(&mut self) -> Result<()> {
        let started = self.timing.clock();
        let frame = self.runtime.extract_scene_sprites()?;
        self.history.record(
            frame,
            self.runtime.scene_revision(),
            self.runtime.app().world(),
        )?;
        self.timing.extracted(started);
        Ok(())
    }

    /// Sample input and run one fixed simulation tick.
    fn tick(&mut self, width: u32, height: u32) -> Result<()> {
        let (camera, input) = self.prepare_tick(width, height)?;
        self.runtime.tick(FIXED_DELTA as f32, input)?;
        // Particles simulate once per scene tick, here, and never from drawing.
        if let Some(Host::InPlace(host)) = &mut self.surface {
            let particles = self.runtime.extract_particles()?;
            host.renderer.advance_particles(&particles)?;
        }
        self.complete_tick(&camera);
        Ok(())
    }

    /// Everything before the runtime's tick: the input it reads and the host services.
    fn prepare_tick(&mut self, width: u32, height: u32) -> Result<(CameraView, ActionFrame)> {
        if let Some(gamepads) = &mut self.gamepads {
            let world = self.runtime.app_mut().world_mut();
            let mut controllers = world.get_resource_or_init::<crate::Controllers>();
            gamepads.sample(&mut self.raw, &mut controllers);
        }
        let (camera, scene) =
            crate::SceneFraming::default().fit(&self.runtime.extract_camera(), width, height)?;
        self.raw.pointer = camera.logical_pointer(self.pointer.position);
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
        let mut input = sample_tick(
            &mut self.mapper,
            &mut self.raw,
            &mut self.latch,
            injected,
            &mut self.previous,
        );
        if self.pointer.current {
            input.pointer_3d = scene.viewport_pointer(self.pointer.position);
        }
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
        Ok((camera, input))
    }

    /// Everything after the runtime's tick: the text and accessibility bridges, the event
    /// trace and the count.
    fn complete_tick(&mut self, camera: &CameraView) {
        if let Some(window) = self.surface.as_ref().and_then(Host::window) {
            let ui = self.runtime.app().world().resource::<GameUi>();
            self.text.sync(window, ui, camera);
            if let Some(access) = &mut self.access {
                let title = self.runtime.project().name.clone();
                access.sync(self.runtime.app_mut().world_mut(), camera, &title);
            }
        }
        self.event_trace.capture(&self.runtime, self.ticks);
        self.ticks += 1;
    }
}
