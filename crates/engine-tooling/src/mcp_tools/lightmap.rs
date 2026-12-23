//! The `lightmap_inspect` and `lightmap_bake` tools. No project code runs: the baker reads the
//! project files, and only `lightmap_bake` writes.

use super::support::with_deadline;
use super::{DEFAULT_BUILD_TIMEOUT, MAX_BUILD_TIMEOUT};
use crate::lightmap::report::{self, Detail};
use crate::lightmap::{CollectRequest, LightmapToolError, RunRequest, inspect, run};
use engine_lightmap::{
    BakeControl, BakePreset, BakeProgress, BakeSettings, LightmapError, SkyMode,
};
use engine_mcp::{
    AccessLevel, Annotations, Tool, ToolContext, ToolDefinition, ToolFailure, ToolOutcome,
    ToolProvider, ToolResult,
    schema::{self, Args},
};
use engine_project::{Project, confined_file};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const DENSITY: std::ops::RangeInclusive<f64> = 0.01..=256.0;
const MAX_SAMPLES: u64 = 16_384;
const MAX_BOUNCES: u64 = 16;

/// Provides `lightmap_inspect`, which only reads, and `lightmap_bake`, which a server lists only
/// with write access.
#[derive(Clone, Copy, Debug, Default)]
pub struct LightmapTools;

impl ToolProvider for LightmapTools {
    fn tools(&self) -> Vec<Box<dyn Tool>> {
        vec![Box::new(InspectTool), Box::new(BakeTool)]
    }
}

struct InspectTool;

impl Tool for InspectTool {
    fn definition(&self) -> ToolDefinition {
        let mut properties = vec![
            (
                "state",
                schema::string_enum(
                    "How the lightmaps relate to the scene and the settings of this call.",
                    &["missing", "fresh", "stale", "incomplete", "supplied"],
                ),
            ),
            (
                "advice",
                schema::string("What the state means and what to do."),
            ),
        ];
        properties.extend(common_output());
        ToolDefinition {
            name: "lightmap_inspect".into(),
            title: "Inspect baked lightmaps".into(),
            description: "Tell whether the baked lightmaps of a scene are missing, fresh, stale \
                (the scene or the bake settings changed), incomplete (files are missing or a bake \
                was interrupted) or supplied by another tool, with the last bake's maps, exposure \
                and noise. Pass the settings that the scene is baked with, because other settings \
                count as stale. Writes nothing and does not execute game code."
                .into(),
            input_schema: schema::object(bake_inputs(), &[]),
            output_schema: Some(schema::output(properties)),
            annotations: Annotations::READ_ONLY,
            access: AccessLevel::Read,
        }
    }

    fn call(&self, cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
        let settings = settings(&Args(args))?;
        let target = Target::find(cx, args, settings)?;
        let found =
            inspect(&target.manifest, &target.request).map_err(|error| failure(error, false))?;
        Ok(ToolResult::new(report::inspection_json(
            &found,
            Detail::BRIEF,
        )))
    }
}

struct BakeTool;

impl Tool for BakeTool {
    fn definition(&self) -> ToolDefinition {
        let mut inputs = bake_inputs();
        inputs.extend([
            (
                "force",
                schema::boolean("Bake even when the lightmaps are fresh.", false),
            ),
            (
                "replace_supplied",
                schema::boolean(
                    "Replace lightmaps and bindings that this tool did not bake.",
                    false,
                ),
            ),
            (
                "timeout_s",
                schema::integer(
                    "Time limit in seconds. A bake that exceeds it leaves the project unchanged.",
                    1,
                    MAX_BUILD_TIMEOUT as i64,
                    Some(DEFAULT_BUILD_TIMEOUT as i64),
                ),
            ),
        ]);
        let mut properties = vec![
            (
                "state_before",
                schema::string("The state that the bake found; see lightmap_inspect."),
            ),
            ("state", schema::string("The state now: fresh.")),
            (
                "baked",
                json!({"type": "boolean", "description": "False when the lightmaps were fresh already and nothing was written."}),
            ),
            (
                "stats",
                json!({"type": ["object", "null"], "description": "Covered and filled texels, rays and dropped triangles; null without a bake."}),
            ),
            (
                "cameras_set",
                json!({"type": "array", "items": {"type": "string"}, "description": "Cameras that were pointed at the asset; at most 40 are listed."}),
            ),
            ("cameras_set_count", json!({"type": "integer"})),
            ("bake_millis", json!({"type": "integer"})),
            (
                "note",
                schema::string("What to do in an open editor after a bake."),
            ),
        ];
        properties.extend(common_output());
        ToolDefinition {
            name: "lightmap_bake".into(),
            title: "Bake lightmaps".into(),
            description: "Bake the indirect light of the static lights, the sky and the unlit \
                meshes of a scene into lightmaps, for the meshes that have a LightmapStatic \
                component. Writes the maps to assets/lightmaps, and updates the indirect asset, \
                the manifest if the asset is new, and the scene (mesh bindings and camera \
                references) in one transaction; deletes the maps of the last bake. Does nothing \
                when the lightmaps are fresh, unless force is set. An error or a timeout leaves \
                the project unchanged. Re-read the scene revision afterwards. Does not execute \
                game code."
                .into(),
            input_schema: schema::object(inputs, &[]),
            output_schema: Some(schema::output(properties)),
            annotations: Annotations::mutation(true, true),
            access: AccessLevel::Write,
        }
    }

    fn call(&self, cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
        cx.require(AccessLevel::Write)?;
        let a = Args(args);
        let settings = settings(&a)?;
        let force = a.boolean("force", false)?;
        let replace_supplied = a.boolean("replace_supplied", false)?;
        let timeout = a.integer("timeout_s", 1, MAX_BUILD_TIMEOUT, DEFAULT_BUILD_TIMEOUT)?;
        let target = Target::find(cx, args, settings)?;
        target.check_descriptors(cx)?;
        let request = RunRequest {
            collect: target.request,
            force,
            replace_supplied,
        };
        let progress = |_: BakeProgress| {};
        let started = Instant::now();
        let (result, timed_out) = with_deadline(Duration::from_secs(timeout), |cancel| {
            let control = BakeControl {
                threads: report::default_threads(),
                cancel,
                progress: &progress,
            };
            run(&target.manifest, &request, &control)
        });
        let found = result.map_err(|error| failure(error, timed_out))?;
        let mut result = report::run_json(&found, Detail::BRIEF);
        result["bake_millis"] = json!(started.elapsed().as_millis() as u64);
        Ok(ToolResult::new(result))
    }
}

/// The arguments that decide what a bake computes.
fn bake_inputs() -> Vec<(&'static str, Value)> {
    vec![
        (
            "scene",
            schema::string(
                "Project-relative scene path (see scene_list). Defaults to the startup scene.",
            ),
        ),
        (
            "camera",
            schema::string(
                "Entity ID of the Camera3D whose exposure, ambient light and atmosphere the maps use. \
                 Defaults to the first active one by ID.",
            ),
        ),
        (
            "preset",
            schema::string_enum(
                "Default settings: draft is 2 texels per metre, 64 samples and 2 bounces; final \
                 (the default) is 8, 256 and 4.",
                &["draft", "final"],
            ),
        ),
        (
            "density",
            json!({"type": "number", "minimum": DENSITY.start(), "maximum": DENSITY.end(),
                "description": "Texels per metre; overrides the preset."}),
        ),
        (
            "samples",
            schema::integer(
                "Paths per texel, an even number; overrides the preset.",
                2,
                MAX_SAMPLES as i64,
                None,
            ),
        ),
        (
            "bounces",
            schema::integer(
                "Diffuse reflections; overrides the preset.",
                1,
                MAX_BOUNCES as i64,
                None,
            ),
        ),
        (
            "sky",
            schema::string_enum(
                "Whether the sky is in the maps (baked, the default) or stays live (realtime).",
                &["baked", "realtime"],
            ),
        ),
    ]
}

fn common_output() -> Vec<(&'static str, Value)> {
    vec![
        (
            "record",
            json!({"type": ["object", "null"], "description": "The last bake: scene, asset, exposure, noise, maps (file and size), and the number of receivers and cameras; null without one."}),
        ),
        (
            "warnings",
            json!({"type": "array", "items": {"type": "object"}, "description": "Problems that do not stop a bake (code, message with what to do); at most 40 are listed."}),
        ),
        ("warning_count", json!({"type": "integer"})),
    ]
}

fn settings(a: &Args<'_>) -> Result<BakeSettings, ToolFailure> {
    let preset = match a.one_of("preset", &["draft", "final"])? {
        Some("draft") => BakePreset::Draft,
        _ => BakePreset::Final,
    };
    let mut settings = BakeSettings::preset(preset);
    if let Some(density) = a.raw("density").filter(|value| !value.is_null()) {
        let density = density.as_f64().filter(|value| DENSITY.contains(value));
        settings.texels_per_metre =
            density.ok_or_else(|| schema::invalid("density", "a number from 0.01 to 256"))? as f32;
    }
    if let Some(samples) = a.optional_integer("samples", 2, MAX_SAMPLES)? {
        settings.samples = samples as u32;
    }
    if let Some(bounces) = a.optional_integer("bounces", 1, MAX_BOUNCES)? {
        settings.bounces = bounces as u32;
    }
    if a.one_of("sky", &["baked", "realtime"])? == Some("realtime") {
        settings.sky = SkyMode::Realtime;
    }
    // The ranges are checked above, so what is left is an odd number of samples.
    settings
        .validate()
        .map_err(|error| ToolFailure::new("invalid_argument", error.to_string()))?;
    Ok(settings)
}

/// The confined files of a call.
struct Target {
    manifest: PathBuf,
    project: Project,
    request: CollectRequest,
}

impl Target {
    /// Every path goes through the checks of the other tools, also the startup scene of the
    /// manifest: nothing outside the root, and nothing in `.git`, `.derived` or `target`.
    fn find(
        cx: &ToolContext<'_>,
        args: &Map<String, Value>,
        settings: BakeSettings,
    ) -> Result<Self, ToolFailure> {
        let a = Args(args);
        let camera = a.optional_string("camera")?.map(str::to_owned);
        // `cx.project()` reads every map, so it fails on a clone without them.
        let manifest = confined_file(cx.root, Path::new("project.json"))
            .ok()
            .filter(|manifest| manifest.parent() == Some(cx.root))
            .ok_or_else(|| {
                ToolFailure::new(
                    "project_missing",
                    "opened project manifest project.json is missing or outside the project root",
                )
                .with_hint("Point the server at a directory that contains project.json.")
            })?;
        // An argument is checked before the project is read.
        let named = a.raw("scene").filter(|value| !value.is_null());
        let named = named
            .map(|scene| cx.existing_file("scene", scene))
            .transpose()?;
        let project = Project::load_for_graph_authoring(&manifest).map_err(ToolFailure::from)?;
        let scene = match named {
            Some(scene) => scene,
            None => cx.existing_file("startup scene", &slash(&project.startup_scene))?,
        };
        let request = CollectRequest {
            scene: Some(PathBuf::from(cx.relative(&scene))),
            camera,
            settings,
        };
        Ok(Self {
            manifest,
            project,
            request,
        })
    }

    /// A bake rewrites the descriptor of an `indirect` asset, whose path comes from the manifest.
    fn check_descriptors(&self, cx: &ToolContext<'_>) -> Result<(), ToolFailure> {
        let assets = self.project.assets.values();
        for asset in assets.filter(|asset| asset.kind == "indirect") {
            cx.existing_file("indirect asset", &slash(&asset.path))?;
        }
        Ok(())
    }
}

fn slash(path: &Path) -> Value {
    json!(path.to_string_lossy().replace('\\', "/"))
}

fn failure(error: LightmapToolError, timed_out: bool) -> ToolFailure {
    if timed_out && matches!(error, LightmapToolError::Bake(LightmapError::Cancelled)) {
        return ToolFailure::new(
            "bake_timeout",
            "the bake exceeded its time limit and was stopped; the project is unchanged",
        )
        .with_hint("Raise timeout_s, or bake with a lower density or fewer samples.");
    }
    let error = match error {
        LightmapToolError::Project(error) => return ToolFailure::from(error),
        error => error,
    };
    let failure = ToolFailure::new(error.code(), error.to_string());
    match report::advice(&error) {
        Some(advice) => failure.with_hint(advice),
        None => failure,
    }
}
