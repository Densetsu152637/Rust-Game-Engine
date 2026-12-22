//! Entry point linked into a native gameplay generation. The callback is a real
//! Rust function operating on the same public ECS/world types as the engine.
use crate::arguments::{RunArguments, parse_run, validate_actions};
use crate::boundary::IntoAnyhow;
use crate::game_location;
use anyhow::{Result, ensure};
use engine_core::EngineApp;
use engine_desktop::RunOptions;
use engine_project::{Project, Runtime, Scene};
use image::ImageEncoder;
use serde_json::json;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::Duration;

pub fn run(configure: fn(&mut EngineApp) -> engine_core::Result<()>) -> i32 {
    // Resolve-only mode (packaging checks) needs no logging, window, GPU or Steam.
    if game_location::resolve_only_requested() {
        return game_location::resolve_only(
            std::env::args_os().skip(1).collect(),
            game_location::current_exe_dir().as_deref(),
            Path::is_file,
            &mut std::io::stdout().lock(),
            &mut std::io::stderr().lock(),
        );
    }
    // A generation is a host binary, so it installs the logging subscriber that
    // makes engine-core lifecycle `tracing` events visible. Output goes to stderr
    // only: stdout carries the run result that the launcher parses. A logging
    // failure must not stop the game.
    let _log = engine_log::init(engine_log::LogConfig::new())
        .inspect_err(|error| eprintln!("warning: logging disabled: {error}"))
        .ok();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| execute(configure)));
    let (value, code) = match result {
        Ok(Ok(report)) => (
            json!({"schema":1,"ok":true,"command":"run","result":report}),
            0,
        ),
        Ok(Err(error)) => {
            eprintln!("{error:#}");
            if let Some(exit) = error.downcast_ref::<engine_project::HostServiceExit>()
                && exit.code == 0
            {
                // The host service asked to end the process quietly (Steam relaunch).
                println!(
                    "{}",
                    json!({"schema":1,"ok":true,"command":"run","result":{"steam":"relaunching"}})
                );
                return 0;
            }
            let project = error.downcast_ref::<engine_project::Error>();
            let code = if let Some(exit) = error.downcast_ref::<engine_project::HostServiceExit>() {
                exit.code
            } else if project
                .is_some_and(|e| e.diagnostics.iter().any(|d| d.code.starts_with("command.")))
            {
                2
            } else {
                3
            };
            let diagnostics = match project {
                Some(project) => serde_json::to_value(&project.diagnostics).unwrap_or_default(),
                None => {
                    json!([{"code":"runtime.failed","severity":"error","file":"","path":"","message":format!("{error:#}")}])
                }
            };
            (
                json!({"schema":1,"ok":false,"command":"run","result":{"diagnostics":diagnostics}}),
                code,
            )
        }
        Err(_) => (
            json!({"schema":1,"ok":false,"command":"run","result":{"diagnostics":[{"code":"runtime.panic","severity":"error","file":"","path":"","message":"Native gameplay panicked; restart from known state"}]}}),
            3,
        ),
    };
    match serde_json::to_writer(std::io::stdout().lock(), &value).and_then(|()| {
        std::io::stdout()
            .write_all(b"\n")
            .map_err(serde_json::Error::io)
    }) {
        Ok(()) => code,
        Err(error) => {
            eprintln!("runtime output: {error}");
            3
        }
    }
}

fn execute(
    configure: fn(&mut EngineApp) -> engine_core::Result<()>,
) -> Result<serde_json::Value> {
    let arguments = game_location::with_bundled_project(
        std::env::args_os().skip(1).collect(),
        game_location::current_exe_dir().as_deref(),
        Path::is_file,
    )?;
    let arguments = parse_run(&arguments)?;
    let mut project = Project::load(&arguments.manifest)?;
    validate_actions(&project, &arguments)?;
    if let Some(file) = &arguments.scene_override {
        apply_scene_override(&mut project, file)?;
    }
    let steam = steam_settings(project.steam.clone(), editor_generation());
    let mut runtime = Runtime::new(project)?;
    configure(runtime.app_mut()).map_err(IntoAnyhow::into_anyhow)?;
    let monitor = StopMonitor::new();
    if let Some(path) = arguments.screenshot.clone() {
        return screenshot(runtime, &arguments, &path, &monitor.shutdown);
    }
    let session = steam
        .as_ref()
        .map(|_| engine_steam::SteamSession::new(engine_steam::default_backend()));
    let services: Vec<Box<dyn engine_project::HostService>> = match (&session, steam) {
        (Some(session), Some(manifest)) => vec![Box::new(engine_steam::SteamPlugin::new(
            session.clone(),
            manifest,
        ))],
        _ => Vec::new(),
    };
    let report = engine_desktop::run_with_services(
        runtime,
        RunOptions {
            headless: arguments.headless,
            ticks: arguments.ticks,
            inputs: arguments.inputs,
            events: arguments.events,
            user_data: arguments.user_data,
            acoustics_backend: arguments.acoustics_backend,
            shutdown: Some(monitor.shutdown.clone()),
        },
        arguments.render_backend,
        services,
    )?;
    let mut value = serde_json::to_value(report)?;
    if let (Some(session), Some(object)) = (&session, value.as_object_mut()) {
        object.insert("steam".into(), engine_steam::status_json(&session.status()));
    }
    Ok(value)
}

/// True in a generation started by the editor for play: those never touch Steam.
fn editor_generation() -> bool {
    std::env::var_os("ENGINE_GENERATION_READY_FILE").is_some()
}

/// The Steam settings a run acts on: none for editor play generations or for
/// projects without a `steam` block.
fn steam_settings(
    manifest: Option<engine_project::SteamManifest>,
    editor_generation: bool,
) -> Option<engine_project::SteamManifest> {
    manifest.filter(|_| !editor_generation)
}

#[cfg(test)]
mod steam_tests {
    use super::steam_settings;
    use engine_project::SteamManifest;

    fn manifest() -> SteamManifest {
        SteamManifest {
            app_id: 480,
            cloud: false,
            required: false,
            rich_presence: Default::default(),
        }
    }

    #[test]
    fn editor_play_generations_never_get_steam() {
        assert!(steam_settings(Some(manifest()), true).is_none());
        assert!(steam_settings(Some(manifest()), false).is_some());
        assert!(steam_settings(None, false).is_none());
    }
}

/// Runs the fixed-tick headless simulation (including scripted input, offline
/// audio and the optional user-data root), then renders the final frame to a PNG
/// through an offscreen GPU target. The report is the normal run report plus a
/// `screenshot` object. No GPU adapter yields the diagnostic
/// `render.gpu.unavailable`.
///
/// The wgpu graphics API is chosen like a visible run's: `--render-backend`,
/// else `ENGINE_RENDER_BACKEND`, else the platform default; an invalid
/// environment value fails before anything is simulated or written.
fn screenshot(
    runtime: Runtime,
    arguments: &RunArguments,
    path: &Path,
    shutdown: &AtomicBool,
) -> Result<serde_json::Value> {
    let backends = engine_desktop::resolve_backends_from_environment(arguments.render_backend);
    screenshot_on(runtime, arguments, path, shutdown, backends)
}

fn screenshot_on(
    mut runtime: Runtime,
    arguments: &RunArguments,
    path: &Path,
    shutdown: &AtomicBool,
    backends: Result<engine_desktop::WgpuBackends>,
) -> Result<serde_json::Value> {
    use engine_desktop::{
        DlssConfig, DlssRequest, FIXED_DELTA, GpuContext, GpuRenderer, GpuRequirements,
        OffscreenTarget, PipelineFeatures, RenderLimits, WgpuOptions,
    };
    use engine_project::input::merge_input;
    use engine_project::rendering3d::{
        FrameGenerationControl, FrameGenerationMode, RenderPipelineControl, UpscalerControl,
    };
    let backends = backends?;
    let [width, height] = arguments.screenshot_size;
    if let Some(root) = &arguments.user_data {
        runtime.set_user_data_root(root.clone())?;
    }
    let mut audio = engine_audio::AudioEngine::offline(engine_audio::AudioConfig::default())?;
    runtime.set_audio(audio.control())?;
    engine_desktop::configure_acoustics(&mut runtime, true, arguments.acoustics_backend)?;
    engine_desktop::install_default_ui_features(runtime.app_mut())?;
    // The image is rendered on the GPU: the same default render features as a window.
    engine_desktop::install_default_render_features(runtime.app_mut())?;
    runtime.start()?;
    let mut event_trace = engine_project::EventTrace::default();
    let result = (|| -> Result<serde_json::Value> {
        // Frame generation needs the previous real frame to generate the
        // frames before the final one.
        let mut previous_frame = None;
        let mut previous = std::collections::BTreeSet::new();
        let mut ticks = 0_u64;
        let mut mixed = [0.0_f32; 1600];
        for tick in 0..arguments.ticks {
            if shutdown.load(Ordering::Acquire) || runtime.app().stop_requested() {
                break;
            }
            let actions = arguments.inputs.get(&tick).cloned().unwrap_or_default();
            let input = merge_input(&Default::default(), &actions, &mut previous);
            runtime.enqueue_scheduled_events(&arguments.events, tick)?;
            runtime.tick(FIXED_DELTA as f32, input)?;
            event_trace.capture(&runtime, tick);
            audio.mix(&mut mixed)?;
            ticks += 1;
            if tick + 2 == arguments.ticks {
                let frame = runtime.extract_scene_frame()?;
                if frame
                    .camera3d
                    .as_ref()
                    .is_some_and(|c| c.camera.frame_generation.mode == FrameGenerationMode::DlssFg)
                {
                    previous_frame = Some(frame);
                }
            }
        }
        let frame = runtime.extract_scene_frame()?;
        let requirements = runtime
            .app_mut()
            .world_mut()
            .remove_resource::<GpuRequirements>()
            .unwrap_or_default();
        let features = runtime
            .app_mut()
            .world_mut()
            .remove_resource::<PipelineFeatures>()
            .unwrap_or_default();
        let dlss = runtime
            .app_mut()
            .world_mut()
            .remove_resource::<DlssConfig>()
            .unwrap_or_default();
        let request = DlssRequest::for_frame(&frame, &dlss);
        let mut options = WgpuOptions {
            backends,
            requirements,
            ..Default::default()
        };
        let instance = GpuContext::instance_with(backends);
        let ray_tracing = pollster::block_on(engine_desktop::prepare_ray_tracing(
            &instance,
            None,
            &mut options,
            &frame,
        ));
        let (gpu, upscaler) = pollster::block_on(engine_desktop::request_upscaler_gpu(
            instance, None, &options, &dlss, request,
        ))
        .map_err(|error| {
            engine_project::Error::new(
                "render.gpu.unavailable",
                format!("No usable GPU adapter for an offscreen render: {error:#}"),
            )
        })?;
        let info = gpu.adapter.get_info();
        let adapter = json!({
            "name": info.name,
            "backend": format!("{:?}", info.backend),
            "device_type": format!("{:?}", info.device_type),
        });
        let target = OffscreenTarget::new(&gpu, width, height)?;
        let mut renderer =
            GpuRenderer::with_upscaler_device(gpu, target.info, RenderLimits::default(), upscaler)?;
        renderer.set_features(features)?;
        // Readiness is now established; use the GPU text route for the final image.
        let frame = runtime.extract_scene_frame()?;
        renderer.note_ray_tracing_request(ray_tracing);
        if let Some(previous) = &previous_frame {
            // The old 3D source advances history once. Its discarded presentation
            // uses the coherent current UI snapshot, prepared above, rather than
            // mixing pre-readiness coverage text with current SDF glyphs.
            let mut warm_up = previous.clone();
            warm_up.sprites = frame.sprites.clone();
            warm_up.materials2d = frame.materials2d.clone();
            renderer.render_scene(&warm_up, &target.view, Some(runtime.app().render_world()))?;
        }
        renderer.render_scene(&frame, &target.view, Some(runtime.app().render_world()))?;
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
        if let Some(mut control) =
            world.get_resource_mut::<engine_project::lights::LightingControl>()
        {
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
        // Generated frames before the final real frame, as sibling PNGs.
        let mut generated = Vec::new();
        for (index, captured) in renderer
            .capture_generated()?
            .into_iter()
            .filter(|f| f.generated)
            .enumerate()
        {
            let mut png = Vec::new();
            image::codecs::png::PngEncoder::new(&mut png).write_image(
                &captured.rgba8,
                captured.width,
                captured.height,
                image::ExtendedColorType::Rgba8,
            )?;
            let generated_path = path.with_file_name(format!(
                "{}-generated-{}.png",
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("screenshot"),
                index + 1
            ));
            std::fs::write(&generated_path, &png)?;
            generated.push(json!({"path": generated_path, "width": captured.width,
                "height": captured.height, "bytes": png.len()}));
        }
        let pixels = target.read_rgba(&renderer.gpu)?;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(
            &pixels,
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )?;
        std::fs::write(path, &png)?;
        Ok(json!({"width": width, "height": height, "bytes": png.len(),
            "path": path, "adapter": adapter, "ticks": ticks, "generated_frames": generated}))
    })();
    let acoustics = runtime.acoustics_status();
    let cleanup = runtime.stop();
    audio.shutdown();
    let shot = result?;
    cleanup?;
    let mut scene = runtime.try_snapshot()?;
    scene.acoustics = acoustics;
    Ok(json!({
        "event_trace": event_trace,
        "ticks": shot["ticks"],
        "fixed_delta": FIXED_DELTA,
        "scene": scene,
        "presented_frames": 0,
        "screenshot": shot,
    }))
}

/// Editor play supplies a validated scene snapshot while retaining the original
/// project's asset root. No authoring file is overwritten to run unsaved edits.
pub fn apply_scene_override(project: &mut Project, file: &Path) -> Result<()> {
    let mut bytes = Vec::new();
    std::fs::File::open(file)?
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 16 * 1024 * 1024,
        "Scene snapshot exceeds 16 MiB"
    );
    let scene: Scene = serde_json::from_slice(&bytes)?;
    project.validate_scene(&scene)?;
    project.scene = scene;
    Ok(())
}

struct StopMonitor {
    shutdown: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl StopMonitor {
    fn new() -> Self {
        let shutdown = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let worker = std::env::var_os("ENGINE_GENERATION_STOP_FILE").map(|file| {
            let shutdown = shutdown.clone();
            let finished = finished.clone();
            thread::spawn(move || {
                while !finished.load(Ordering::Acquire) {
                    if Path::new(&file).is_file() {
                        shutdown.store(true, Ordering::Release);
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            })
        });
        Self {
            shutdown,
            finished,
            worker,
        }
    }
}
impl Drop for StopMonitor {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_desktop::resolve_wgpu_backends;

    fn runtime(directory: &Path) -> Runtime {
        std::fs::write(
            directory.join("project.json"),
            r#"{"schema":1,"name":"shot","startup_scene":"main.scene.json","assets":[],"inputActions":{}}"#,
        )
        .unwrap();
        std::fs::write(
            directory.join("main.scene.json"),
            r#"{"schema":1,"scene_id":"scene:main","entities":[]}"#,
        )
        .unwrap();
        Runtime::new(Project::load(directory.join("project.json")).unwrap()).unwrap()
    }

    #[test]
    fn an_invalid_graphics_api_fails_the_screenshot_path_before_anything_is_written() {
        let directory = tempfile::tempdir().unwrap();
        let png = directory.path().join("shot.png");
        let arguments = parse_run(&[
            directory.path().join("project.json").into_os_string(),
            "--screenshot".into(),
            png.clone().into_os_string(),
        ])
        .unwrap();
        let error = screenshot_on(
            runtime(directory.path()),
            &arguments,
            &png,
            &AtomicBool::new(false),
            resolve_wgpu_backends(arguments.render_backend, Some("glide")),
        )
        .unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("ENGINE_RENDER_BACKEND"), "{text}");
        assert!(
            text.contains("primary, vulkan, dx12, metal, gl or all"),
            "{text}"
        );
        assert!(!png.exists());
        assert!(
            error
                .downcast_ref::<engine_project::Error>()
                .is_none_or(|e| e
                    .diagnostics
                    .iter()
                    .all(|d| d.code != "render.gpu.unavailable")),
            "a bad selection is not a missing GPU"
        );
    }

    #[test]
    fn the_render_backend_flag_overrides_a_bad_environment_value() {
        let backends =
            resolve_wgpu_backends(Some(engine_desktop::WgpuBackends::Dx12), Some("glide"));
        assert_eq!(backends.unwrap(), engine_desktop::WgpuBackends::Dx12);
    }
}
