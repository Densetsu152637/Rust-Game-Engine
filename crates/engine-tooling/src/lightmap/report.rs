//! What the command line and the MCP tools say about a bake: results as JSON, and warnings,
//! states and errors in words that say what to do.
use super::error::LightmapToolError;
use super::run::Inspection;
use super::types::{BakeRecord, BakeState, RunReport, ToolWarning};
use engine_lightmap::{BakeWarning, LightmapError};
use serde_json::{Value, json};
use std::num::NonZeroUsize;
use std::path::Path;

/// What to do after the files of a scene changed on disk.
pub(crate) const RELOAD_NOTE: &str = "If an editor has this scene open, reload the scene there \
    before you save it: saving the old scene would undo this change.";

/// How much of the lists of a report is shown. The number of all entries is always given.
#[derive(Clone, Copy)]
pub(crate) struct Detail {
    /// Entity IDs in one warning.
    names: usize,
    /// Warnings and cameras.
    items: usize,
}

impl Detail {
    pub(crate) const FULL: Self = Self {
        names: usize::MAX,
        items: usize::MAX,
    };
    /// Fits in one MCP message: an entity ID has at most 256 bytes.
    pub(crate) const BRIEF: Self = Self {
        names: 8,
        items: 40,
    };
}

/// One worker per hardware thread, within the limit of the baker.
pub(crate) fn default_threads() -> NonZeroUsize {
    let threads = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    NonZeroUsize::new(threads.min(256)).unwrap_or(NonZeroUsize::MIN)
}

pub(crate) fn run_json(report: &RunReport, detail: Detail) -> Value {
    let stats = report.stats.map(|stats| {
        json!({
            "covered_texels": stats.covered_texels,
            "filled_texels": stats.filled_texels,
            "rays": stats.rays,
            "dropped_triangles": stats.dropped_triangles,
        })
    });
    let cameras = &report.cameras_set;
    let mut result = json!({
        "state_before": report.state_before,
        "state": BakeState::Fresh,
        "baked": report.baked,
        "record": report.record.as_ref().map(record_json),
        "stats": stats,
        "cameras_set": &cameras[..cameras.len().min(detail.items)],
        "cameras_set_count": cameras.len(),
        "warnings": warnings_json(&report.warnings, detail),
        "warning_count": report.warnings.len(),
    });
    if report.baked {
        result["note"] = json!(RELOAD_NOTE);
    }
    result
}

pub(crate) fn inspection_json(found: &Inspection, detail: Detail) -> Value {
    json!({
        "state": found.state,
        "advice": state_text(found.state),
        "record": found.record.as_ref().map(record_json),
        "warnings": warnings_json(&found.warnings, detail),
        "warning_count": found.warnings.len(),
    })
}

/// The part of a record that a reader needs; bindings and cameras only as numbers.
fn record_json(record: &BakeRecord) -> Value {
    let maps = record.payloads.iter();
    json!({
        "scene": record.scene.to_string_lossy(),
        "asset": record.asset,
        "created_asset": record.created_asset,
        "exposure": record.exposure,
        "noise": record.noise,
        "maps": maps.map(|map| json!({"file": map.file, "size": map.size})).collect::<Vec<_>>(),
        "receivers": record.bindings.len(),
        "cameras": record.cameras.len(),
    })
}

/// The warnings in the shape of diagnostics.
pub(crate) fn warnings_json(warnings: &[ToolWarning], detail: Detail) -> Vec<Value> {
    let shown = warnings.iter().take(detail.items);
    shown
        .map(|warning| {
            let (code, message) = warning_text(warning, detail.names);
            warning_json(code, Path::new(""), &message)
        })
        .collect()
}

pub(crate) fn warning_json(code: &str, file: &Path, message: &str) -> Value {
    json!({"code": code, "severity": "warning", "file": file.to_string_lossy(), "path": "",
        "message": message})
}

/// The first `most` names, and how many there are besides.
fn names(list: &[String], most: usize) -> String {
    let shown = list[..list.len().min(most)].join(", ");
    match list.len().saturating_sub(most) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

fn warning_text(warning: &ToolWarning, most: usize) -> (&'static str, String) {
    match warning {
        ToolWarning::LightsWithoutShadows { lights } => (
            "lightmap.warning.unshadowed_light",
            format!(
                "These static lights have shadows off, so their light passes through walls in the \
                 maps, as it does in the game: {}. Unless you want that, set `shadows.enabled` to \
                 true on them and bake again.",
                names(lights, most)
            ),
        ),
        ToolWarning::FarFromOrigin { entities } => (
            "lightmap.warning.far_from_origin",
            format!(
                "These static objects are over 10 km from the world origin, where the bake rounds \
                 positions to 1 mm or more: {}. If their light looks displaced, move the scene \
                 closer to the origin.",
                names(entities, most)
            ),
        ),
        ToolWarning::CameraExposureDiffers { camera, exposure } => (
            "lightmap.warning.exposure",
            format!(
                "Camera {camera} has the exposure {exposure}, but the maps hold that of the baked \
                 camera, so baked light looks too bright or too dark through {camera}. Give all \
                 cameras of the scene the same exposure, or name the camera that matters most \
                 with the `camera` option."
            ),
        ),
        ToolWarning::CameraAtmosphereDiffers { camera } => (
            "lightmap.warning.atmosphere",
            format!(
                "Camera {camera} has another atmosphere or altitude than the baked camera, so the \
                 baked light of the sky and the suns does not fit its picture exactly. A few metres \
                 of height do not matter. Otherwise give all cameras of the scene the same \
                 atmosphere, or name the camera that matters most with the `camera` option."
            ),
        ),
        ToolWarning::EnvironmentMismatch { asset, relative } => (
            "lightmap.warning.environment",
            format!(
                "The `diffuse` coefficients of the global environment of {asset} differ from its \
                 cube by up to {:.0}%, so baked and other objects get a different sky light. \
                 Compute the coefficients again from the same cube.",
                relative * 100.0
            ),
        ),
        ToolWarning::LodMismatch { entity, level } => (
            "lightmap.warning.lod",
            format!(
                "Level {level} of the MeshLods of {entity} uses its second UV set differently from \
                 level 0, so the baked light shifts when the level changes. Give the level the \
                 same second UV layout as level 0."
            ),
        ),
        ToolWarning::ScreenGiReplacesLightmap { camera } => (
            "lightmap.warning.gi",
            format!(
                "Camera {camera} has ray-traced diffuse GI on, which replaces the baked light \
                 where it runs. To see the maps, turn off `diffuse_gi` in its RayTracing component."
            ),
        ),
        ToolWarning::FileNotDeleted { path } => (
            "lightmap.warning.file",
            format!(
                "The old map {} was not deleted, because its content changed or another program \
                 uses it. Delete it yourself if nothing needs it.",
                path.display()
            ),
        ),
        ToolWarning::Bake(warning) => bake_warning_text(warning),
    }
}

fn bake_warning_text(warning: &BakeWarning) -> (&'static str, String) {
    match warning {
        BakeWarning::ChartGap { entity, texels } => (
            "lightmap.warning.uv2_gap",
            format!(
                "Two charts in the second UV set of {entity} are only {texels:.1} texels apart, so \
                 light can bleed between them. Leave more room between the charts, or raise the \
                 density."
            ),
        ),
        BakeWarning::BlackRegion { entity } => (
            "lightmap.warning.black",
            format!(
                "The baked light of {entity} is entirely black. If light should reach it, the \
                 wrong side was baked: change `side` in its LightmapStatic component."
            ),
        ),
        BakeWarning::RegionInsideSolid { entity } => (
            "lightmap.warning.inside_solid",
            format!(
                "{entity} lies entirely inside a closed mesh, so its baked light may be wrong. If \
                 that mesh is a room, set `side` to `back` in its LightmapStatic component."
            ),
        ),
        BakeWarning::LargeFill { entity, share } => (
            "lightmap.warning.filled",
            format!(
                "{:.0}% of {entity} lies inside closed meshes and took the light of the texels \
                 around it. If one of these meshes is a room, set `side` to `back` in its \
                 LightmapStatic component; otherwise split {entity} where it enters them.",
                share * 100.0
            ),
        ),
        other => ("lightmap.warning.other", format!("{other:?}")),
    }
}

/// What a state means, and what to do about it.
pub(crate) fn state_text(state: BakeState) -> &'static str {
    match state {
        BakeState::Missing => "The scene has no baked lightmaps. Bake it.",
        BakeState::Fresh => "The baked lightmaps are up to date.",
        BakeState::Stale => {
            "The scene, its content or the bake settings differ from the last bake. Bake it again; \
             if only the settings differ, give the ones you baked with."
        }
        BakeState::Incomplete => {
            "Baked files are missing or were changed, or a bake was interrupted. Bake the scene \
             again to repair it."
        }
        BakeState::Supplied => {
            "The scene uses lightmaps or bindings that this tool did not bake. A bake replaces \
             them only if you allow it."
        }
    }
}

/// What to do about an error of a bake or an inspection, where the message does not say it.
pub(crate) fn advice(error: &LightmapToolError) -> Option<&'static str> {
    Some(match error {
        LightmapToolError::Bake(error) => return bake_advice(error),
        LightmapToolError::AtmosphereUnsupported { .. } => {
            "Correct the `atmosphere` of these cameras. The table in docs/rendering-atmosphere.md has \
             the ranges."
        }
        LightmapToolError::SkyRealtimeWithProbes { .. } => {
            "Bake the sky too, or remove the local probes."
        }
        LightmapToolError::CameraConflict { .. } => {
            "Let all cameras of the scene name the same indirect asset."
        }
        LightmapToolError::NoCamera => "Add a Camera3D: its exposure is part of the maps.",
        LightmapToolError::NotStatic { .. } => {
            "Remove LightmapStatic from it, or remove what moves or changes it."
        }
        LightmapToolError::NothingToBake => {
            "Add LightmapStatic to the meshes that should hold baked light."
        }
        LightmapToolError::Supplied { .. } => {
            "To replace them, set the option `replace_supplied` (`--replace-supplied`)."
        }
        LightmapToolError::Conflict { .. } => "Save your work in other programs and bake again.",
        LightmapToolError::Busy => "Wait until it has ended.",
        LightmapToolError::Restore { .. } => {
            "Remove the cause, then bake or clear again: both repair the project."
        }
        LightmapToolError::Project(_)
        | LightmapToolError::Record { .. }
        | LightmapToolError::Unsupported(_) => return None,
    })
}

fn bake_advice(error: &LightmapError) -> Option<&'static str> {
    match error {
        LightmapError::Limit { .. } => Some("Lower the settings, or mark less as static."),
        LightmapError::MissingUv2 { .. } => Some(
            "Give these meshes, and every level of their MeshLods, a second UV set (glTF \
             TEXCOORD_1), or set `receive` to false in LightmapStatic.",
        ),
        LightmapError::InvalidUv2 { .. } => Some(
            "Unwrap the mesh again: the second UV set must lie in 0..1, without overlaps and \
             without charts that have no area.",
        ),
        LightmapError::AtlasFull { .. } => Some("Lower the density, or mark less as static."),
        LightmapError::Cancelled => Some("The project is unchanged."),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lists_name_the_first_and_count_the_rest() {
        let list = ["a", "b", "c"].map(str::to_owned);
        assert_eq!(names(&list, usize::MAX), "a, b, c");
        assert_eq!(names(&list, 3), "a, b, c");
        assert_eq!(names(&list, 1), "a and 2 more");
    }

    /// The worst brief report: every name has 256 bytes that JSON escapes, once more in the text
    /// copy that MCP sends beside the structured result.
    #[test]
    fn a_brief_report_fits_in_one_message() {
        let id = "\"".repeat(256);
        let entities = vec![id.clone(); 5000];
        let report = RunReport {
            state_before: BakeState::Missing,
            baked: true,
            record: None,
            stats: None,
            cameras_set: entities.clone(),
            warnings: vec![ToolWarning::FarFromOrigin { entities }; 5000],
        };
        let result = run_json(&report, Detail::BRIEF);
        assert_eq!(result["warning_count"], 5000);
        assert_eq!(result["cameras_set_count"], 5000);
        let structured = result.to_string();
        let text = json!(structured).to_string();
        assert!(structured.len() + text.len() < engine_mcp::MAX_MESSAGE_BYTES);
    }

    #[test]
    fn the_full_report_leaves_nothing_out() {
        let entities: Vec<String> = (0..100).map(|index| format!("e{index}")).collect();
        let warnings = vec![ToolWarning::LightsWithoutShadows { lights: entities }; 100];
        let shown = warnings_json(&warnings, Detail::FULL);
        assert_eq!(shown.len(), 100);
        assert!(shown[99]["message"].as_str().unwrap().contains("e99"));
    }
}
