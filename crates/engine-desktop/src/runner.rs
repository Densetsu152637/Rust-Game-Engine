use crate::accessibility::AccessBridge;
use crate::{
    BACKEND_ENV_VAR, CameraView, DlssConfig, DlssRequest, FrameHistory, FramePacer,
    GpuRequirements, PipelineFeatures, RenderLimits, WgpuBackends, WgpuOptions, WindowSurface,
    input::{Gamepads, PressLatch, TextBridge, sample_tick, window_input},
};
use anyhow::{Context, Result, ensure};
pub use engine_acoustics::BackendPreference;
use engine_acoustics::ServiceMode;
use engine_acoustics_gpu::{GpuOptions, gpu_backends};
use engine_audio::{AudioConfig, AudioEngine};
use engine_project::{
    EventSchedule, EventTrace, HostService, Runtime,
    acoustics::{AcousticControl, AcousticHost},
    input::{ActionMapper, RawInput, merge_input},
    remap_ui::RawInputTokens,
    rendering3d::{FrameGenerationControl, RenderPipelineControl, UpscalerControl},
    runtime::{InputSettings, RuntimeSnapshot},
    ui_tree::GameUi,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::{Window, WindowId},
};

pub const FIXED_DELTA: f64 = 1.0 / 60.0;

/// Shortest wait, in seconds, between simulation steps while nothing is shown.
const MIN_IDLE_WAIT: f64 = 0.001;

pub struct RunOptions {
    pub headless: bool,
    /// Number of fixed simulation updates, in 1..=1,000,000.
    pub ticks: u64,
    /// Zero-based fixed tick -> held injected actions. An absent action releases
    /// on the following tick; consecutive entries stay held without new presses.
    pub inputs: BTreeMap<u64, BTreeSet<String>>,
    /// Stable-ID events injected immediately before their zero-based fixed tick.
    pub events: EventSchedule,
    pub user_data: Option<PathBuf>,
    /// Replaces the scene's authored `AcousticEnvironment.backend` for the whole
    /// run (`--acoustics-backend`). `None` keeps the authored request.
    pub acoustics_backend: Option<BackendPreference>,
    /// Checked at tick boundaries. Cooperative shutdown runs game cleanup before
    /// releasing native devices; the generation launcher owns the flag.
    pub shutdown: Option<Arc<AtomicBool>>,
}
impl Default for RunOptions {
    fn default() -> Self {
        Self {
            headless: false,
            ticks: 1_000_000,
            inputs: BTreeMap::new(),
            events: EventSchedule::default(),
            user_data: None,
            acoustics_backend: None,
            shutdown: None,
        }
    }
}

#[derive(Serialize)]
pub struct RunReport {
    pub event_trace: EventTrace,
    pub profile: engine_core::ProfileSnapshot,
    pub ticks: u64,
    pub fixed_delta: f64,
    pub scene: RuntimeSnapshot,
    pub presented_frames: u64,
}

/// Parse an `--acoustics-backend` value: `auto`, `ray_query`, `compute` or `cpu`.
/// The component spellings `gpu_ray_query` and `gpu_compute` are accepted too.
pub fn parse_acoustics_backend(text: &str) -> Result<BackendPreference> {
    Ok(match text {
        "auto" => BackendPreference::Auto,
        "cpu" => BackendPreference::Cpu,
        "compute" | "gpu_compute" => BackendPreference::GpuCompute,
        "ray_query" | "gpu_ray_query" => BackendPreference::GpuRayQuery,
        other => anyhow::bail!(
            "unknown acoustics backend {other:?}; expected auto, ray_query, compute or cpu"
        ),
    })
}

/// Give the runtime its acoustic propagation backends: the GPU tiers in the
/// design's Auto order (ray query, then compute; the service appends the CPU
/// tier), a synchronous service for headless runs so they stay deterministic, and
/// the mixer rate for convolution kernels. A host that already called
/// [`Runtime::set_acoustics`] keeps its own configuration. The GPU tiers open
/// their own wgpu devices when the service first selects them, independent of the
/// renderer, and only for a scene with an `engine.AcousticEnvironment`; a forced
/// `cpu` never opens one.
pub fn configure_acoustics(
    runtime: &mut Runtime,
    headless: bool,
    backend: Option<BackendPreference>,
) -> Result<()> {
    if !runtime.app().world().contains_resource::<AcousticHost>() {
        let mode = if headless {
            ServiceMode::Synchronous
        } else {
            ServiceMode::Threaded
        };
        runtime.set_acoustics(gpu_backends(&GpuOptions::default()), mode)?;
    }
    runtime.set_acoustics_output_rate(AudioConfig::default().sample_rate)?;
    if let Some(preference) = backend
        && let Some(mut control) = runtime
            .app_mut()
            .world_mut()
            .get_resource_mut::<AcousticControl>()
    {
        control.override_backend = Some(preference);
    }
    Ok(())
}

/// Pick the wgpu graphics API for a run. An explicit `option` wins and the
/// environment is ignored; otherwise `env_value` (the content of
/// `ENGINE_RENDER_BACKEND`) selects it, and unset or blank means
/// [`WgpuBackends::Primary`]. Unknown values are an error listing the accepted ones.
pub fn resolve_wgpu_backends(
    option: Option<WgpuBackends>,
    env_value: Option<&str>,
) -> Result<WgpuBackends> {
    if let Some(backends) = option {
        return Ok(backends);
    }
    Ok(WgpuBackends::from_env_value(env_value)?.unwrap_or_default())
}

/// [`resolve_wgpu_backends`] reading `ENGINE_RENDER_BACKEND` from the process
/// environment. Every consumer of the selection (visible runs, headless runs,
/// offscreen screenshots) goes through this so a typo fails the same way.
pub fn resolve_backends_from_environment(option: Option<WgpuBackends>) -> Result<WgpuBackends> {
    match std::env::var(BACKEND_ENV_VAR) {
        Ok(value) => resolve_wgpu_backends(option, Some(&value)),
        Err(std::env::VarError::NotPresent) => resolve_wgpu_backends(option, None),
        Err(std::env::VarError::NotUnicode(_)) if option.is_some() => {
            resolve_wgpu_backends(option, None)
        }
        Err(std::env::VarError::NotUnicode(_)) => {
            anyhow::bail!("{BACKEND_ENV_VAR} is not valid unicode")
        }
    }
}

/// Run a native generation. Headless mode never initializes winit, GPU, gamepad
/// or audio devices. Native mode must be called from the process main thread.
///
/// The wgpu graphics API comes from `ENGINE_RENDER_BACKEND`
/// (`primary|vulkan|dx12|metal|gl|all`, default primary); see
/// [`run_with_wgpu_backends`] to choose it explicitly.
pub fn run(runtime: Runtime, options: RunOptions) -> Result<RunReport> {
    run_with_wgpu_backends(runtime, options, None)
}

/// [`run`] with an explicit wgpu graphics API. `None` resolves the
/// `ENGINE_RENDER_BACKEND` environment variable (invalid values are an error,
/// even for headless runs, so typos surface). `Some(backends)` ignores the
/// environment. Headless runs never create a device.
pub fn run_with_wgpu_backends(
    runtime: Runtime,
    options: RunOptions,
    backends: Option<WgpuBackends>,
) -> Result<RunReport> {
    run_with_services(runtime, options, backends, Vec::new())
}

/// [`run_with_wgpu_backends`] with host services. Each service's
/// `before_graphics` runs once, in order, before any audio or graphics device
/// exists (an error ends the run); `before_tick` runs once before every fixed
/// tick; `after_gpu_idle` runs in reverse order once the runtime has stopped and
/// the GPU is idle. Services also run in headless mode.
///
/// The first thing it does is check the CPU for the x86-64-v3 baseline (AVX2 and
/// FMA on x86_64; see `engine_cpu::check_cpu_baseline`) and fail with that error.
pub fn run_with_services(
    mut runtime: Runtime,
    options: RunOptions,
    backends: Option<WgpuBackends>,
    services: Vec<Box<dyn HostService>>,
) -> Result<RunReport> {
    engine_cpu::check_cpu_baseline()?;
    let mut services = ServiceSet(services);
    let backends = resolve_backends_from_environment(backends)?;
    ensure!(
        (1..=1_000_000).contains(&options.ticks),
        "ticks must be 1..=1000000"
    );
    options.events.validate_run(options.ticks)?;
    for (tick, actions) in &options.inputs {
        ensure!(
            *tick < options.ticks,
            "input tick {tick} exceeds run length"
        );
        for action in actions {
            ensure!(
                runtime.project().input_bindings.contains_key(action),
                "unknown injected action {action}"
            );
        }
    }
    if let Some(path) = &options.user_data {
        runtime.set_user_data_root(path.clone())?;
    }
    for index in 0..services.0.len() {
        if let Err(exit) = services.0[index].before_graphics(&mut runtime) {
            let name = services.0[index].name().to_owned();
            // Dropping the set runs `after_gpu_idle` for every service.
            return Err(anyhow::Error::new(exit).context(format!("host service {name}")));
        }
    }
    // Default world and physics render features, merged with the game's own;
    // headless runs only list them in the preview status.
    if options.headless {
        crate::defaults::register_headless_defaults(runtime.app_mut())?;
    } else {
        crate::install_default_render_features(runtime.app_mut())?;
    }
    let audio = if options.headless {
        AudioEngine::offline(AudioConfig::default())?
    } else {
        AudioEngine::device(AudioConfig::default())?
    };
    runtime.set_audio(audio.control())?;
    configure_acoustics(&mut runtime, options.headless, options.acoustics_backend)?;
    let mapper = ActionMapper::new(runtime.bindings().clone())?;
    let start = runtime.start();
    if let Err(error) = start {
        return Err(stop_after_error(&mut runtime, error.into()));
    }
    if options.headless {
        return run_headless(runtime, options, audio, services);
    }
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
    app.services.finish();
    combine(
        app.error.take().map_or(event_result, Err),
        combine(
            combine(cleanup, gpu_cleanup),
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

/// Owns the host services. `after_gpu_idle` runs for all of them, in reverse
/// order, exactly once: explicitly after the GPU is idle on a normal finish, or on
/// drop for any early return (a failed `before_graphics`, audio, event-loop or
/// runtime start error), including services whose own `before_graphics` never ran.
struct ServiceSet(Vec<Box<dyn HostService>>);

impl ServiceSet {
    fn finish(&mut self) {
        for service in self.0.iter_mut().rev() {
            service.after_gpu_idle();
        }
        self.0.clear();
    }
}

impl Drop for ServiceSet {
    fn drop(&mut self) {
        self.finish();
    }
}

fn combine(result: Result<()>, cleanup: Result<()>) -> Result<()> {
    match (result, cleanup) {
        (Err(error), Err(cleanup)) => {
            Err(error.context(format!("cleanup also failed: {cleanup:#}")))
        }
        (Err(error), _) => Err(error),
        (_, cleanup) => cleanup,
    }
}

fn stop_after_error(runtime: &mut Runtime, error: anyhow::Error) -> anyhow::Error {
    match runtime.stop() {
        Ok(()) => error,
        Err(cleanup) => error.context(format!("runtime cleanup also failed: {cleanup}")),
    }
}

fn run_headless(
    mut runtime: Runtime,
    options: RunOptions,
    mut audio: AudioEngine,
    mut services: ServiceSet,
) -> Result<RunReport> {
    let mut previous = BTreeSet::new();
    let mut ticks = 0;
    let mut event_trace = EventTrace::default();
    let mut audio_frame = [0.0_f32; 1600]; // 48,000 / 60 frames, stereo.
    let result = (|| -> Result<()> {
        for tick in 0..options.ticks {
            if stop_requested(&runtime, &options) {
                break;
            }
            let actions = options.inputs.get(&tick).cloned().unwrap_or_default();
            let input = merge_input(&Default::default(), &actions, &mut previous);
            runtime.enqueue_scheduled_events(&options.events, tick)?;
            for service in &mut services.0 {
                service.before_tick(&mut runtime, tick);
            }
            runtime.tick(FIXED_DELTA as f32, input)?;
            event_trace.capture(&runtime, tick);
            audio.mix(&mut audio_frame)?;
            ticks += 1;
        }
        publish_preview_status(&mut runtime)
    })();
    let acoustics = runtime.acoustics_status();
    let cleanup = runtime.stop().map_err(anyhow::Error::from);
    audio.shutdown();
    services.finish();
    combine(result, cleanup)?;
    Ok(RunReport {
        event_trace,
        profile: runtime.app().profile(),
        ticks,
        fixed_delta: FIXED_DELTA,
        scene: {
            let mut scene = runtime.try_snapshot()?;
            scene.acoustics = acoustics;
            scene
        },
        presented_frames: 0,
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

/// Publish the render feature state a renderer would resolve for the active
/// camera; headless runs never render, so the state stays `not_rendered`.
fn publish_preview_status(runtime: &mut Runtime) -> Result<()> {
    let Some(requested) = runtime.render_pipeline_status() else {
        return Ok(());
    };
    let world = runtime.app_mut().world_mut();
    let status = crate::preview_pipeline_status(
        world.get_resource::<PipelineFeatures>(),
        &requested.overrides,
    )?;
    if let Some(mut control) = world.get_resource_mut::<RenderPipelineControl>() {
        control.status = status;
    }
    Ok(())
}

fn stop_requested(runtime: &Runtime, options: &RunOptions) -> bool {
    options
        .shutdown
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Acquire))
        || runtime.app().stop_requested()
        || !runtime.app().is_running()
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
        let run = u64::from(step.ticks).min(self.options.ticks - self.ticks);
        for index in 0..run {
            if stop_requested(&self.runtime, &self.options) {
                event_loop.exit();
                return Ok(());
            }
            self.tick(size.width, size.height)?;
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
            let shown = host
                .present_scene(&scene, Some(self.runtime.app().render_world()))?
                .is_some();
            if shown {
                publish_upscaler_status(&mut self.runtime, &host.renderer);
            }
            self.present_skipped = !shown;
            if shown {
                self.presented_frames += 1;
            }
        }
        if finished {
            event_loop.exit();
        }
        Ok(())
    }

    /// Extract the frame for the tick just run into the presentation history. The history
    /// keeps only the sprite layer, so only that layer is extracted; the full scene frame
    /// (3D draws, lights, post-processing) is built once per presented frame.
    fn record_frame(&mut self) -> Result<()> {
        let frame = self.runtime.extract_scene_sprites()?;
        self.history.push(frame, self.runtime.scene_revision());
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

impl ApplicationHandler for DesktopRunner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.surface.is_some() {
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
            let requirements = self
                .runtime
                .app_mut()
                .world_mut()
                .remove_resource::<GpuRequirements>()
                .unwrap_or_default();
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
                self.surface
                    .as_mut()
                    .unwrap()
                    .resize(size.width, size.height)
                    .map_err(anyhow::Error::from)
            }
            WindowEvent::ScaleFactorChanged { .. } => {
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

#[cfg(test)]
mod run_tests {
    use super::*;
    use anyhow::anyhow;

    #[test]
    fn combine_passes_through_two_successes() {
        assert!(combine(Ok(()), Ok(())).is_ok());
    }

    #[test]
    fn combine_surfaces_a_cleanup_failure_after_success() {
        let error = combine(Ok(()), Err(anyhow!("cleanup broke"))).unwrap_err();
        assert_eq!(error.to_string(), "cleanup broke");
    }

    #[test]
    fn combine_keeps_the_primary_error_when_cleanup_succeeds() {
        let error = combine(Err(anyhow!("tick failed")), Ok(())).unwrap_err();
        assert_eq!(error.to_string(), "tick failed");
    }

    #[test]
    fn combine_reports_both_failures_with_the_primary_first() {
        let error =
            combine(Err(anyhow!("tick failed")), Err(anyhow!("gpu idle failed"))).unwrap_err();
        let text = format!("{error:#}");
        assert!(
            text.starts_with("cleanup also failed: gpu idle failed"),
            "{text}"
        );
        assert!(text.ends_with("tick failed"), "{text}");
    }

    #[test]
    fn fixed_delta_is_one_sixtieth_of_a_second() {
        assert_eq!(FIXED_DELTA, 1.0 / 60.0);
        assert!((FIXED_DELTA * 60.0 - 1.0).abs() < 1e-12);
    }

    #[test]
    fn default_options_describe_a_native_open_ended_run() {
        let options = RunOptions::default();
        assert!(!options.headless);
        assert_eq!(options.ticks, 1_000_000);
        assert!(options.inputs.is_empty());
        assert!(options.user_data.is_none());
        assert!(options.shutdown.is_none());
    }

    #[test]
    fn explicit_backends_win_over_the_environment() {
        assert_eq!(
            resolve_wgpu_backends(Some(WgpuBackends::Dx12), Some("vulkan")).unwrap(),
            WgpuBackends::Dx12
        );
        assert_eq!(
            resolve_wgpu_backends(Some(WgpuBackends::Gl), Some("garbage")).unwrap(),
            WgpuBackends::Gl
        );
    }

    #[test]
    fn environment_selects_the_graphics_api_case_insensitively() {
        for (value, expected) in [
            ("vulkan", WgpuBackends::Vulkan),
            (" DX12 ", WgpuBackends::Dx12),
            ("Metal", WgpuBackends::Metal),
            ("gl", WgpuBackends::Gl),
            ("all", WgpuBackends::All),
            ("wgpu", WgpuBackends::Primary),
            ("auto", WgpuBackends::Primary),
        ] {
            assert_eq!(
                resolve_wgpu_backends(None, Some(value)).unwrap(),
                expected,
                "{value}"
            );
        }
    }

    #[test]
    fn unset_or_blank_environment_defaults_to_primary() {
        assert_eq!(
            resolve_wgpu_backends(None, None).unwrap(),
            WgpuBackends::Primary
        );
        assert_eq!(
            resolve_wgpu_backends(None, Some("  ")).unwrap(),
            WgpuBackends::Primary
        );
    }

    #[test]
    fn unknown_values_name_the_variable_and_the_accepted_apis() {
        let error = resolve_wgpu_backends(None, Some("glide"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("ENGINE_RENDER_BACKEND"), "{error}");
        assert!(
            error.contains("primary, vulkan, dx12, metal, gl or all"),
            "{error}"
        );
    }
}
