//! Entry point linked into a native gameplay generation. The callback is a real
//! Rust function operating on the same public ECS/world types as the engine.
use crate::arguments::{parse_run, validate_actions};
use crate::boundary::IntoAnyhow;
use crate::game_location;
use anyhow::{Result, ensure};
use engine_core::EngineApp;
use engine_desktop::RunOptions;
use engine_project::{Project, Runtime, Scene};
use screenshot::screenshot;
use serde_json::json;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::Duration;

mod screenshot;

/// Runs a native game generation from the process arguments and returns its exit code.
/// `configure` registers the gameplay on the loaded project's app. The result is
/// printed to stdout as one JSON line; failures and panics are reported there and in
/// the exit code.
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

fn execute(configure: fn(&mut EngineApp) -> engine_core::Result<()>) -> Result<serde_json::Value> {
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
            pipelined: pipelined(editor_generation()),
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

/// True in a generation started by the editor for play: those never touch Steam and never
/// use a render thread.
fn editor_generation() -> bool {
    std::env::var_os("ENGINE_GENERATION_READY_FILE").is_some()
}

/// Editor play presents on the main thread, so a crash or a reload has one thread to
/// unwind; other generations use the option's default, off. `ENGINE_PIPELINED` overrides this
/// option, so the launcher (`RunningGeneration`) sets it to `0` as well.
fn pipelined(editor_generation: bool) -> bool {
    !editor_generation && RunOptions::default().pipelined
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

/// Editor play supplies a validated scene snapshot while retaining the original
/// project's asset root. No authoring file is overwritten to run unsaved edits.
///
/// # Errors
///
/// Fails when the snapshot cannot be read, exceeds 16 MiB, is not a scene, or does not
/// validate against `project`.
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
    use super::screenshot::screenshot_on;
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
    fn editor_play_does_not_ask_for_a_render_thread() {
        assert!(!pipelined(true));
        assert!(!pipelined(false));
        assert_eq!(pipelined(false), RunOptions::default().pipelined);
    }

    #[test]
    fn the_render_backend_flag_overrides_a_bad_environment_value() {
        let backends =
            resolve_wgpu_backends(Some(engine_desktop::WgpuBackends::Dx12), Some("glide"));
        assert_eq!(backends.unwrap(), engine_desktop::WgpuBackends::Dx12);
    }
}
