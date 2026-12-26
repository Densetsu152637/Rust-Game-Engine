//! The desktop run loop: run options and reports, backend selection and the
//! startup shared by the headless and windowed loops.
use crate::{BACKEND_ENV_VAR, WgpuBackends};
use anyhow::{Result, ensure};
pub use engine_acoustics::BackendPreference;
use engine_acoustics::ServiceMode;
use engine_acoustics_gpu::{GpuOptions, gpu_backends};
use engine_audio::{AudioConfig, AudioEngine};
use engine_project::{
    EventSchedule, EventTrace, HostService, Runtime,
    acoustics::{AcousticControl, AcousticHost},
    input::ActionMapper,
    runtime::RuntimeSnapshot,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
};

mod desktop;
mod headless;
mod render_thread;
mod shutdown;
mod timing;

use desktop::run_windowed;
use headless::run_headless;
pub use render_thread::RenderThreadError;
use shutdown::{ServiceSet, stop_after_error};

/// Length of one simulation tick, in seconds.
pub const FIXED_DELTA: f64 = 1.0 / 60.0;

/// Environment variable that overrides [`RunOptions::pipelined`] of a windowed run: `0` or
/// `1`. Unset or blank keeps the option. One binary can so be measured both ways.
pub const PIPELINED_ENV_VAR: &str = "ENGINE_PIPELINED";

/// Options of one [`run`].
pub struct RunOptions {
    /// Run without a window, renderer, gamepad or audio device. Acoustic GPU tiers may
    /// still open a GPU device (see [`configure_acoustics`]); force
    /// [`BackendPreference::Cpu`] with `acoustics_backend` to avoid that.
    pub headless: bool,
    /// Number of fixed simulation updates, in 1..=1,000,000.
    pub ticks: u64,
    /// Zero-based fixed tick -> held injected actions. An absent action releases
    /// on the following tick; consecutive entries stay held without new presses.
    pub inputs: BTreeMap<u64, BTreeSet<String>>,
    /// Stable-ID events injected immediately before their zero-based fixed tick.
    pub events: EventSchedule,
    /// Root directory of the runtime's user data; `None` leaves it unset.
    pub user_data: Option<PathBuf>,
    /// Replaces the scene's authored `AcousticEnvironment.backend` for the whole
    /// run (`--acoustics-backend`). `None` keeps the authored request.
    pub acoustics_backend: Option<BackendPreference>,
    /// Checked at tick boundaries. Cooperative shutdown runs game cleanup before
    /// releasing native devices; the generation launcher owns the flag.
    pub shutdown: Option<Arc<AtomicBool>>,
    /// Present on a render thread that overlaps the next redraw's simulation. The simulation
    /// is the same either way; a press reaches the screen at most one presented frame later.
    /// `false` presents on the calling thread between the ticks. Off by default on every
    /// platform; a game opts in with `true`. The runner does not read the project's
    /// `threading.render_thread`: a host passes it here. Headless runs ignore this option.
    /// [`PIPELINED_ENV_VAR`] overrides it.
    pub pipelined: bool,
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
            pipelined: false,
        }
    }
}

/// What a finished run did.
#[derive(Serialize)]
pub struct RunReport {
    /// Trace of the events of the run, captured after every fixed tick.
    pub event_trace: EventTrace,
    /// Profiler snapshot at the end of the run.
    pub profile: engine_core::ProfileSnapshot,
    /// Fixed ticks run.
    pub ticks: u64,
    /// Length of one tick, in seconds.
    pub fixed_delta: f64,
    /// Snapshot of the runtime at the end of the run.
    pub scene: RuntimeSnapshot,
    /// Frames presented; zero for headless runs.
    pub presented_frames: u64,
}

/// Parse an `--acoustics-backend` value: `auto`, `ray_query`, `compute` or `cpu`.
/// The component spellings `gpu_ray_query` and `gpu_compute` are accepted too.
///
/// # Errors
///
/// Returns an error for any other value.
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
///
/// # Errors
///
/// Returns an error if the runtime rejects the acoustic backends or the output rate.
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
///
/// # Errors
///
/// Returns an error if `option` is `None` and `env_value` is unknown.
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
///
/// # Errors
///
/// Returns an error if `option` is `None` and the variable is unknown or not valid
/// unicode.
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

/// Whether a windowed run presents on a render thread: `env_value` (the content of
/// [`PIPELINED_ENV_VAR`]) when it is `0` or `1`, otherwise `option`.
///
/// # Errors
///
/// Returns an error for any other value that is not blank.
pub fn resolve_pipelined(option: bool, env_value: Option<&str>) -> Result<bool> {
    match env_value.map(str::trim) {
        None | Some("") => Ok(option),
        Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(other) => {
            anyhow::bail!(
                "{PIPELINED_ENV_VAR}={other:?} is not a pipelining setting; expected 0 or 1"
            )
        }
    }
}

/// Run a native generation. Headless mode never initializes winit, GPU, gamepad
/// or audio devices. Native mode must be called from the process main thread.
///
/// The wgpu graphics API comes from `ENGINE_RENDER_BACKEND`
/// (`primary|vulkan|dx12|metal|gl|all`, default primary); see
/// [`run_with_wgpu_backends`] to choose it explicitly.
///
/// # Errors
///
/// Returns the errors of [`run_with_services`].
pub fn run(runtime: Runtime, options: RunOptions) -> Result<RunReport> {
    run_with_wgpu_backends(runtime, options, None)
}

/// [`run`] with an explicit wgpu graphics API. `None` resolves the
/// `ENGINE_RENDER_BACKEND` environment variable (invalid values are an error,
/// even for headless runs, so typos surface). `Some(backends)` ignores the
/// environment. Headless runs never create a device.
///
/// # Errors
///
/// Returns the errors of [`run_with_services`].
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
///
/// # Errors
///
/// Returns an error if the CPU lacks the baseline, the backend selection, `options` or
/// [`PIPELINED_ENV_VAR`] are invalid, a host service fails, starting or ticking the runtime fails, the window
/// or graphics host fails, or cleanup fails.
pub fn run_with_services(
    mut runtime: Runtime,
    mut options: RunOptions,
    backends: Option<WgpuBackends>,
    services: Vec<Box<dyn HostService>>,
) -> Result<RunReport> {
    engine_cpu::check_cpu_baseline()?;
    let mut services = ServiceSet(services);
    let backends = resolve_backends_from_environment(backends)?;
    validate_options(&runtime, &options)?;
    if !options.headless {
        let value = std::env::var_os(PIPELINED_ENV_VAR);
        let value = value.as_ref().map(|value| value.to_string_lossy());
        options.pipelined = resolve_pipelined(options.pipelined, value.as_deref())?;
        if options.pipelined {
            // The task pools are sized at start-up, before the render thread exists.
            runtime.reserve_render_thread()?;
        }
    }
    if let Some(path) = &options.user_data {
        runtime.set_user_data_root(path.clone())?;
    }
    run_before_graphics(&mut services, &mut runtime)?;
    let (audio, mapper) = start_runtime(&mut runtime, &options)?;
    if options.headless {
        return run_headless(runtime, options, audio, services);
    }
    run_windowed(runtime, options, backends, services, audio, mapper)
}

/// Check the tick count, the scheduled events and the injected inputs of a run.
fn validate_options(runtime: &Runtime, options: &RunOptions) -> Result<()> {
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
    Ok(())
}

/// Run every service's `before_graphics` in order, stopping at the first error.
fn run_before_graphics(services: &mut ServiceSet, runtime: &mut Runtime) -> Result<()> {
    for index in 0..services.0.len() {
        if let Err(exit) = services.0[index].before_graphics(runtime) {
            let name = services.0[index].name().to_owned();
            // Dropping the set runs `after_gpu_idle` for every service.
            return Err(anyhow::Error::new(exit).context(format!("host service {name}")));
        }
    }
    Ok(())
}

/// Register the render features, open the audio and acoustics backends and start
/// the runtime. A failed start stops the runtime before returning.
fn start_runtime(
    runtime: &mut Runtime,
    options: &RunOptions,
) -> Result<(AudioEngine, ActionMapper)> {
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
        let world = runtime.app_mut().world_mut();
        world.init_resource::<crate::Controllers>();
        world.init_resource::<crate::OutputSelection>();
        AudioEngine::device(AudioConfig::default())?
    };
    runtime.set_audio(audio.control())?;
    configure_acoustics(runtime, options.headless, options.acoustics_backend)?;
    let mapper = ActionMapper::new(runtime.bindings().clone())?;
    let start = runtime.start();
    if let Err(error) = start {
        return Err(stop_after_error(runtime, error.into()));
    }
    Ok((audio, mapper))
}

#[cfg(test)]
mod run_tests;
