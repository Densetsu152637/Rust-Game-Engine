//! `engine project lightmaps`: bakes, checks or clears the lightmaps of one scene.
//! `engine project unwrap-uv2`: copies a mesh with a generated second UV set. Also the lightmap
//! warnings of `engine project package`.

use super::Outcome;
use super::errors::{diagnostic, usage};
use super::options::options;
use crate::lightmap::report::{self, Detail};
use crate::lightmap::{
    BakeState, CollectRequest, LightmapToolError, RunRequest, ToolWarning, clear_scene, inspect,
    preflight, run, unwrap_uv2,
};
use anyhow::Result;
use engine_lightmap::{
    BakeControl, BakePhase, BakePreset, BakeProgress, BakeSettings, LightmapError, SkyMode,
};
use engine_project::{Project, load_scene};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Write;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const LIGHTMAPS_USAGE: &str = "Usage: engine project lightmaps <manifest> [--scene S] [--camera C] [--preset draft|final] [--density N] [--samples N] [--bounces N] [--sky baked|realtime] [--threads N] [--check | --clear] [--force] [--replace-supplied]";
const UNWRAP_USAGE: &str =
    "Usage: engine project unwrap-uv2 <manifest> <mesh-asset> --output-id <new-asset>";
/// Options without a value.
const SWITCHES: [&str; 4] = ["--check", "--clear", "--force", "--replace-supplied"];
const VALUES: [&str; 8] = [
    "--scene",
    "--camera",
    "--preset",
    "--density",
    "--samples",
    "--bounces",
    "--sky",
    "--threads",
];
const MAX_THREADS: usize = 256;

type Flags = BTreeMap<String, String>;

/// The checked command line.
struct Arguments {
    manifest: PathBuf,
    action: Action,
}

enum Action {
    Bake(RunRequest, NonZeroUsize),
    Check(CollectRequest),
    Clear {
        scene: Option<PathBuf>,
        replace_supplied: bool,
    },
}

pub(super) fn lightmaps(arguments: &[OsString]) -> Result<Outcome> {
    let Arguments { manifest, action } = parse(arguments)?;
    match action {
        Action::Bake(request, threads) => bake(&manifest, &request, threads),
        Action::Check(request) => check(&manifest, &request),
        Action::Clear {
            scene,
            replace_supplied,
        } => clear(&manifest, scene.as_deref(), replace_supplied),
    }
}

fn parse(arguments: &[OsString]) -> Result<Arguments> {
    let (switches, rest) = split_switches(arguments)?;
    let (args, flags) = options(&rest, &VALUES)?;
    let [manifest] = args.as_slice() else {
        return Err(usage(LIGHTMAPS_USAGE));
    };
    let on = |switch: &str| switches.contains(switch);
    // An option that the action would ignore is a mistake.
    let refuse = |action: &str, names: &[&str]| {
        let ignored = |name: &&&str| on(name) || flags.contains_key(**name);
        match names.iter().find(ignored) {
            Some(name) => Err(usage(format!("{name} does not apply to {action}"))),
            None => Ok(()),
        }
    };
    let scene = flags.get("--scene").map(PathBuf::from);
    let action = if on("--clear") {
        refuse("--clear", &VALUES[1..])?;
        refuse("--clear", &["--check", "--force"])?;
        Action::Clear {
            scene,
            replace_supplied: on("--replace-supplied"),
        }
    } else {
        let collect = CollectRequest {
            scene,
            camera: flags.get("--camera").cloned(),
            settings: settings(&flags)?,
        };
        if on("--check") {
            refuse("--check", &["--threads", "--force", "--replace-supplied"])?;
            Action::Check(collect)
        } else {
            let request = RunRequest {
                collect,
                force: on("--force"),
                replace_supplied: on("--replace-supplied"),
            };
            Action::Bake(request, threads(&flags)?)
        }
    };
    Ok(Arguments {
        manifest: PathBuf::from(manifest),
        action,
    })
}

/// Takes the switches out, because every option of [`options`] has a value.
fn split_switches(arguments: &[OsString]) -> Result<(BTreeSet<&'static str>, Vec<OsString>)> {
    let mut found = BTreeSet::new();
    let mut rest = Vec::new();
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        let text = argument.to_str().unwrap_or_default();
        if let Some(switch) = SWITCHES.into_iter().find(|switch| *switch == text) {
            if !found.insert(switch) {
                return Err(usage(format!("Duplicate option: {switch}")));
            }
            continue;
        }
        rest.push(argument.clone());
        // An entity or a file may have the name of a switch.
        if VALUES.contains(&text) {
            rest.extend(arguments.next().cloned());
        }
    }
    Ok((found, rest))
}

fn number<T: FromStr>(flags: &Flags, name: &str) -> Result<Option<T>> {
    let parse = |text: &String| {
        text.parse::<T>()
            .map_err(|_| usage(format!("{name} must be a number, got {text:?}")))
    };
    flags.get(name).map(parse).transpose()
}

fn settings(flags: &Flags) -> Result<BakeSettings> {
    let preset = match flags.get("--preset").map(String::as_str) {
        None | Some("final") => BakePreset::Final,
        Some("draft") => BakePreset::Draft,
        Some(other) => return Err(usage(format!("Unknown preset: {other}"))),
    };
    let sky = match flags.get("--sky").map(String::as_str) {
        None | Some("baked") => SkyMode::Baked,
        Some("realtime") => SkyMode::Realtime,
        Some(other) => return Err(usage(format!("Unknown sky mode: {other}"))),
    };
    let base = BakeSettings::preset(preset);
    let settings = BakeSettings {
        texels_per_metre: number(flags, "--density")?.unwrap_or(base.texels_per_metre),
        samples: number(flags, "--samples")?.unwrap_or(base.samples),
        bounces: number(flags, "--bounces")?.unwrap_or(base.bounces),
        sky,
        ..base
    };
    settings
        .validate()
        .map_err(|error| usage(error.to_string()))?;
    Ok(settings)
}

fn threads(flags: &Flags) -> Result<NonZeroUsize> {
    let Some(threads) = number::<NonZeroUsize>(flags, "--threads")? else {
        return Ok(report::default_threads());
    };
    if threads.get() > MAX_THREADS {
        return Err(usage(format!("--threads must be 1 to {MAX_THREADS}")));
    }
    Ok(threads)
}

fn bake(manifest: &Path, request: &RunRequest, threads: NonZeroUsize) -> Result<Outcome> {
    // Nothing sets the flag: Ctrl-C ends the process, and until the bake has ended nothing is
    // written.
    let cancel = AtomicBool::new(false);
    let shown = AtomicU64::new(0);
    let progress = |progress: BakeProgress| show_progress(&shown, progress);
    let control = BakeControl {
        threads,
        cancel: &cancel,
        progress: &progress,
    };
    match run(manifest, request, &control) {
        Ok(found) => {
            show_warnings(&found.warnings);
            Ok(Outcome::Json(report::run_json(&found, Detail::FULL)))
        }
        Err(error) => failed(error, report::advice),
    }
}

fn check(manifest: &Path, request: &CollectRequest) -> Result<Outcome> {
    let found = match inspect(manifest, request) {
        Ok(found) => found,
        Err(error) => return failed(error, report::advice),
    };
    show_warnings(&found.warnings);
    let mut result = report::inspection_json(&found, Detail::FULL);
    if found.state == BakeState::Fresh {
        return Ok(Outcome::Json(result));
    }
    let code = format!("lightmap.state.{}", state_name(found.state));
    result["diagnostics"] = json!([diagnostic(&code, report::state_text(found.state))]);
    Ok(Outcome::Failed(1, result))
}

fn clear(manifest: &Path, scene: Option<&Path>, replace_supplied: bool) -> Result<Outcome> {
    match clear_scene(manifest, scene, replace_supplied) {
        Ok(warnings) => {
            show_warnings(&warnings);
            Ok(Outcome::Json(json!({
                "cleared": true,
                "warnings": report::warnings_json(&warnings, Detail::FULL),
                "warning_count": warnings.len(),
                "note": report::RELOAD_NOTE,
            })))
        }
        Err(error) => failed(error, |error| match error {
            LightmapToolError::Supplied { .. } => Some(
                "If the scene has a bake, `--replace-supplied` clears it and drops them; without \
                 a bake there is nothing to clear.",
            ),
            other => report::advice(other),
        }),
    }
}

/// Unwraps on the command line only: the call cannot be interrupted, except by ending the process.
pub(super) fn unwrap_mesh(arguments: &[OsString]) -> Result<Outcome> {
    let (args, flags) = options(arguments, &["--output-id"])?;
    let ([manifest, mesh], Some(output_id)) = (args.as_slice(), flags.get("--output-id")) else {
        return Err(usage(UNWRAP_USAGE));
    };
    let mesh = mesh
        .to_str()
        .ok_or_else(|| usage("The ID of the mesh asset must be UTF-8"))?;
    match unwrap_uv2(Path::new(manifest), mesh, output_id) {
        Ok(report) => Ok(Outcome::Json(serde_json::to_value(report)?)),
        Err(error) => failed(error, unwrap_advice),
    }
}

fn unwrap_advice(error: &LightmapToolError) -> Option<&'static str> {
    match error {
        LightmapToolError::Busy => Some("Wait until it has ended."),
        LightmapToolError::Conflict { .. } => {
            Some("Save your work in other programs and run the command again.")
        }
        LightmapToolError::Restore { .. } => Some(
            "Remove the cause. A new mesh file that the manifest does not list does no harm and \
             can be deleted.",
        ),
        _ => None,
    }
}

fn state_name(state: BakeState) -> &'static str {
    match state {
        BakeState::Missing => "missing",
        BakeState::Fresh => "fresh",
        BakeState::Stale => "stale",
        BakeState::Incomplete => "incomplete",
        BakeState::Supplied => "supplied",
    }
}

/// The failure of a command. A project error keeps all its diagnostics.
fn failed(
    error: LightmapToolError,
    advice: impl Fn(&LightmapToolError) -> Option<&'static str>,
) -> Result<Outcome> {
    let error = match error {
        LightmapToolError::Project(error) => return Err(error.into()),
        error => error,
    };
    let message = match advice(&error) {
        Some(advice) => format!("{error}. {advice}"),
        None => error.to_string(),
    };
    let internal = matches!(error, LightmapToolError::Bake(LightmapError::Internal(_)));
    let mut found = diagnostic(error.code(), message);
    if let LightmapToolError::Conflict { path } | LightmapToolError::Record { path, .. } = &error {
        found["file"] = json!(path.to_string_lossy());
    }
    let code = if internal { 3 } else { 1 };
    Ok(Outcome::Failed(code, json!({"diagnostics": [found]})))
}

/// A closed stderr must not stop a bake or hide its result, so it is not an error here.
fn say(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

fn show_warnings(warnings: &[ToolWarning]) {
    for warning in report::warnings_json(warnings, Detail::FULL) {
        say(&format!(
            "warning: {}",
            warning["message"].as_str().unwrap_or_default()
        ));
    }
}

/// Prints every tenth of a phase once. Reports come from all workers and out of order; `shown` is
/// the number of steps up to the last printed one.
fn show_progress(shown: &AtomicU64, progress: BakeProgress) {
    let (phase, name) = match progress.phase {
        BakePhase::Prepare => (0, "Preparing"),
        BakePhase::Trace => (1, "Tracing"),
        BakePhase::Filter => (2, "Finishing"),
        _ => return,
    };
    let tenth = (progress.done.saturating_mul(10) / progress.total.max(1)).min(10);
    let step = phase * 11 + tenth + 1;
    if shown.fetch_max(step, Ordering::Relaxed) < step {
        say(&format!("{name}: {}%", tenth * 10));
    }
}

/// Warnings for the scenes of a project whose lightmaps are not up to date. A problem here never
/// stops a package: the game runs with stale maps, and without maps it uses probes and ambient
/// light.
pub(super) fn package_warnings(project: &Project) -> Vec<Value> {
    let assets = project.assets.values();
    let scenes = assets.filter(|asset| asset.kind == "scene");
    let scenes: BTreeSet<&Path> = scenes
        .map(|asset| asset.path.as_path())
        .chain([project.startup_scene.as_path()])
        .collect();
    let warnings: Vec<Value> = scenes
        .into_iter()
        .filter_map(|scene| scene_warning(project, scene))
        .collect();
    for warning in &warnings {
        tracing::warn!(
            "{}: {}",
            warning["file"].as_str().unwrap_or_default(),
            warning["message"].as_str().unwrap_or_default()
        );
    }
    warnings
}

/// Only a scene that is marked for a bake or has one is checked: most projects use no lightmaps,
/// and maps from another tool are fine without a bake.
fn scene_warning(project: &Project, scene: &Path) -> Option<Value> {
    let marked = load_scene(&project.root, scene).is_ok_and(|scene| {
        let mut entities = scene.entities.iter();
        entities.any(|entity| entity.components.lightmap_static.is_some())
    });
    let baked = match preflight(&project.manifest, Some(scene)) {
        Ok(state) => !matches!(state, Some(BakeState::Missing | BakeState::Supplied)),
        Err(error) => matches!(error, LightmapToolError::Record { .. }),
    };
    if !marked && !baked {
        return None;
    }
    let request = CollectRequest {
        scene: Some(scene.to_owned()),
        ..CollectRequest::default()
    };
    let (code, message) = match inspect(&project.manifest, &request) {
        Ok(found) => match found.state {
            BakeState::Fresh => return None,
            BakeState::Stale => (
                "lightmap.state.stale".to_owned(),
                "The baked lightmaps do not belong to this content with the default settings. If \
                 you bake with other settings, ignore this after `engine project lightmaps \
                 --check` with those settings has passed; otherwise bake again."
                    .to_owned(),
            ),
            state => (
                format!("lightmap.state.{}", state_name(state)),
                report::state_text(state).to_owned(),
            ),
        },
        Err(error) => (
            error.code().to_owned(),
            format!("The lightmaps could not be checked: {error}"),
        ),
    };
    Some(report::warning_json(&code, scene, &message))
}

/// Adds the warnings, if any, to the result of a package.
pub(super) fn with_warnings(outcome: Outcome, warnings: Vec<Value>) -> Outcome {
    match outcome {
        Outcome::Json(mut result) if !warnings.is_empty() => {
            result["warnings"] = Value::Array(warnings);
            Outcome::Json(result)
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(text: &str) -> Vec<OsString> {
        text.split_whitespace().map(OsString::from).collect()
    }

    fn error(text: &str) -> String {
        match parse(&arguments(text)) {
            Ok(_) => panic!("{text} must be refused"),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn a_bake_takes_every_setting() {
        let parsed = parse(&arguments(
            "--force project.json --scene a.json --camera --check --preset draft --density 4.5 \
             --samples 32 --bounces 3 --sky realtime --threads 2 --replace-supplied",
        ))
        .unwrap();
        assert_eq!(parsed.manifest, Path::new("project.json"));
        let Action::Bake(request, threads) = parsed.action else {
            panic!("`--check` is the name of the camera here");
        };
        assert_eq!(threads.get(), 2);
        assert!(request.force && request.replace_supplied);
        assert_eq!(request.collect.camera.as_deref(), Some("--check"));
        assert_eq!(request.collect.scene.as_deref(), Some(Path::new("a.json")));
        let expected = BakeSettings {
            texels_per_metre: 4.5,
            samples: 32,
            bounces: 3,
            sky: SkyMode::Realtime,
            ..BakeSettings::preset(BakePreset::Draft)
        };
        assert_eq!(request.collect.settings, expected);
    }

    #[test]
    fn values_out_of_range_and_options_without_effect_are_refused() {
        for text in [
            "",
            "a.json b.json",
            "a.json --density 0",
            "a.json --density NaN",
            "a.json --density 257",
            "a.json --samples 3",
            "a.json --samples 16386",
            "a.json --samples -2",
            "a.json --bounces 17",
            "a.json --threads 0",
            "a.json --threads 257",
            "a.json --preset best",
            "a.json --sky none",
            "a.json --scene",
            "a.json --force --force",
            "a.json --check --clear",
            "a.json --check --force",
            "a.json --check --threads 2",
            "a.json --check --replace-supplied",
            "a.json --clear --force",
            "a.json --clear --camera c",
            "a.json --clear --density 2",
        ] {
            assert!(!error(text).is_empty(), "{text}");
        }
        assert_eq!(
            error("a.json --check --force"),
            "--force does not apply to --check"
        );
    }

    #[test]
    fn a_package_result_has_warnings_only_when_there_are_some() {
        let result =
            |warnings| match with_warnings(Outcome::Json(json!({"format": "dir"})), warnings) {
                Outcome::Json(result) => result,
                _ => panic!("the package succeeded"),
            };
        assert_eq!(result(Vec::new()), json!({"format": "dir"}));
        let warning = report::warning_json("lightmap.state.stale", Path::new("a.json"), "old");
        let result = result(vec![warning.clone()]);
        assert_eq!(result["format"], "dir");
        assert_eq!(result["warnings"], json!([warning]));
    }

    #[test]
    fn progress_never_goes_back() {
        let shown = AtomicU64::new(0);
        let at = |phase, done| {
            show_progress(
                &shown,
                BakeProgress {
                    phase,
                    done,
                    total: 100,
                },
            );
            shown.load(Ordering::Relaxed)
        };
        assert_eq!(at(BakePhase::Prepare, 100), 11);
        assert_eq!(at(BakePhase::Trace, 55), 17);
        assert_eq!(at(BakePhase::Trace, 20), 17);
        assert_eq!(at(BakePhase::Filter, 0), 23);
    }
}
