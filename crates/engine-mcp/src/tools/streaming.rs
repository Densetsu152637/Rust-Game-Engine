//! Level streaming tools: split a scene into cell documents, build HLOD proxies and inspect a
//! partition manifest.
//!
//! * `streaming_partition` assigns a scene's entities to grid cells by position and writes one
//!   cell document per (cell, data layer) plus the `partition` manifest. Positions are stored
//!   relative to the cell corner so they stay precise far from the origin.
//! * `streaming_hlod` merges each cell's static meshes into one simplified proxy mesh
//!   (`engine-mesh-lod`) and records it in the manifest.
//! * `streaming_info` summarises a manifest and answers "what would load here".
//!
//! The tools only read and write project files; they never execute game code.
mod hlod;
mod info;
mod partition;

use self::{hlod::hlod, info::info, partition::partition};
use super::{Spec, tool};
use crate::{
    config::AccessLevel,
    paths,
    registry::{Annotations, Tool, ToolContext, ToolFailure},
    schema,
};
use engine_streaming::{CellKey, GridPlane, PartitionManifest};
use serde_json::{Map, Value, json};
use std::path::PathBuf;

const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_CELL_FILES: usize = 8192;
const MAX_HLOD_CELLS: usize = 2048;
const MAX_LISTED: usize = 64;
const MAX_SKIPPED: usize = 32;
const STRIP_CHUNK: usize = 900;

#[expect(
    clippy::too_many_lines,
    reason = "data table: one literal registry entry per tool"
)]
pub(super) fn tools() -> Vec<Box<dyn Tool>> {
    vec![
        tool(
            Spec {
                name: "streaming_partition",
                title: "Partition scene into cells",
                description: "Split a scene into world-partition cells. Entities (with their children) are assigned to grid cells by the position of their root entity (absolute position = origin_offset + local position) and written as one scene document per cell and data layer (layer = the root's engine.DataLayer component, default none) into output_dir, plus partition.json (project asset kind `partition`) listing the cells. Root positions are stored relative to the cell corner. Cameras, engine.WorldPartition / engine.StreamingSource entities, `exclude`d ids and anything without a Transform stay in the scene. Never overwrites: every target must be new. With strip=true the moved entities are removed from the scene (requires expected_revision). Attach the result with an engine.WorldPartition component whose manifest is the new asset id.",
                input: schema::object(
                    vec![
                        ("scene", schema::string("Project-relative scene to split.")),
                        (
                            "output_dir",
                            schema::string(
                                "Project-relative directory for the cell files and partition.json (created when missing, one level).",
                            ),
                        ),
                        (
                            "cell_size",
                            json!({"type": "number", "minimum": 1.0, "maximum": 10_000_000.0,
                                "description": "Cell edge length in metres."}),
                        ),
                        (
                            "plane",
                            schema::string_enum(
                                "`xz` (default): vertical columns; `xyz`: also divide height.",
                                &["xz", "xyz"],
                            ),
                        ),
                        (
                            "origin_offset",
                            json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3,
                                "description": "Absolute position (f64 metres) of the scene origin; default [0,0,0]."}),
                        ),
                        (
                            "exclude",
                            schema::array_of(
                                "Entity ids (and their children) that stay in the scene.",
                                json!({"type": "string"}),
                                4096,
                            ),
                        ),
                        (
                            "strip",
                            schema::boolean("Remove the moved entities from the scene.", false),
                        ),
                        (
                            "expected_revision",
                            schema::string(
                                "Scene revision; required with strip, checked when given.",
                            ),
                        ),
                        (
                            "dry_run",
                            schema::boolean("Plan and report without writing anything.", false),
                        ),
                    ],
                    &["scene", "output_dir", "cell_size"],
                ),
                output: schema::output(vec![
                    ("manifest", json!({"type": "string"})),
                    ("hash", json!({"type": "string"})),
                    ("written", json!({"type": "boolean"})),
                    ("cells", json!({"type": "integer"})),
                    ("moved_entities", json!({"type": "integer"})),
                    ("kept_entities", json!({"type": "integer"})),
                    ("skipped", json!({"type": "array"})),
                    ("sample", json!({"type": "array"})),
                    ("asset", json!({"type": "object"})),
                    ("revision", json!({"type": "string"})),
                ]),
                annotations: Annotations::mutation(false, false),
                access: AccessLevel::Write,
            },
            partition,
        ),
        tool(
            Spec {
                name: "streaming_hlod",
                title: "Build cell HLOD proxies",
                description: "Build a merged, simplified HLOD proxy mesh for every cell of a partition manifest that contains static meshes (MeshRenderer entities, transformed by their parent chain) and record it in the manifest. Proxies are written to <manifest dir>/hlod/ (project JSON mesh format, cell-local space) and shown by the runtime while the cell is not loaded. Existing proxy files named by the manifest are replaced; other existing files are never touched. proxy_ratio is the kept triangle fraction (0, 1]; max_proxy_triangles caps each proxy. Supply expected_hash (from streaming_info or a previous call) to guard concurrent edits.",
                input: schema::object(
                    vec![
                        (
                            "manifest",
                            schema::string("Project-relative partition manifest."),
                        ),
                        (
                            "proxy_ratio",
                            json!({"type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0, "default": 0.1,
                                "description": "Fraction of merged triangles kept."}),
                        ),
                        (
                            "max_proxy_triangles",
                            schema::integer("Triangle cap per proxy.", 1, 65_536, Some(2048)),
                        ),
                        (
                            "expected_hash",
                            schema::string("`hash` of the manifest being updated."),
                        ),
                        (
                            "dry_run",
                            schema::boolean("Build and report without writing.", false),
                        ),
                    ],
                    &["manifest"],
                ),
                output: schema::output(vec![
                    ("manifest", json!({"type": "string"})),
                    ("previous_hash", json!({"type": "string"})),
                    ("hash", json!({"type": "string"})),
                    ("saved", json!({"type": "boolean"})),
                    ("built", json!({"type": "integer"})),
                    ("skipped", json!({"type": "array"})),
                    ("source_triangles", json!({"type": "integer"})),
                    ("proxy_triangles", json!({"type": "integer"})),
                    ("proxies", json!({"type": "array"})),
                ]),
                annotations: Annotations::mutation(true, false),
                access: AccessLevel::Write,
            },
            hlod,
        ),
        tool(
            Spec {
                name: "streaming_info",
                title: "Inspect partition manifest",
                description: "Summarise a partition manifest: grid, cell and entity counts, bytes, data layers, HLOD coverage, key bounds and missing cell files. Page through `cells` with offset/limit. With position (absolute metres) and radius it also lists the cells whose box is within radius of the point, nearest first - the cells a streaming source there would load. Reads files only; the live state of a running world is `streaming` in the runtime snapshot.",
                input: schema::object(
                    vec![
                        (
                            "manifest",
                            schema::string("Project-relative partition manifest."),
                        ),
                        (
                            "offset",
                            schema::integer("Cells to skip (paging).", 0, 10_000_000, Some(0)),
                        ),
                        (
                            "limit",
                            schema::integer("Most cells to list.", 1, 256, Some(64)),
                        ),
                        (
                            "position",
                            json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3,
                                "description": "Absolute position to query."}),
                        ),
                        (
                            "radius",
                            json!({"type": "number", "minimum": 0.0, "maximum": 1.0e9,
                                "description": "With position: list cells within this distance."}),
                        ),
                    ],
                    &["manifest"],
                ),
                output: schema::output(vec![
                    ("manifest", json!({"type": "string"})),
                    ("hash", json!({"type": "string"})),
                    ("cell_size", json!({"type": "number"})),
                    ("plane", json!({"type": "string"})),
                    ("cell_count", json!({"type": "integer"})),
                    ("entities", json!({"type": "integer"})),
                    ("bytes", json!({"type": "integer"})),
                    ("layers", json!({"type": "array"})),
                    ("hlod_cells", json!({"type": "integer"})),
                    ("bounds", json!({"type": "object"})),
                    ("missing_files", json!({"type": "array"})),
                    ("cells", json!({"type": "array"})),
                    ("truncated", json!({"type": "boolean"})),
                    ("within", json!({"type": "array"})),
                ]),
                annotations: Annotations::READ_ONLY,
                access: AccessLevel::Read,
            },
            info,
        ),
    ]
}

// ---------------------------------------------------------------------------------------
// shared helpers
// ---------------------------------------------------------------------------------------

fn failure(code: &str, message: impl Into<String>) -> ToolFailure {
    ToolFailure::new(code, message)
}

fn number(
    args: &Map<String, Value>,
    name: &str,
    min: f64,
    max: f64,
    default: Option<f64>,
) -> Result<f64, ToolFailure> {
    match args.get(name).filter(|v| !v.is_null()) {
        None => default.ok_or_else(|| schema::invalid(name, "a number")),
        Some(value) => value
            .as_f64()
            .filter(|v| v.is_finite() && *v >= min && *v <= max)
            .ok_or_else(|| schema::invalid(name, &format!("a number from {min} to {max}"))),
    }
}

fn vec3(args: &Map<String, Value>, name: &str) -> Result<Option<[f64; 3]>, ToolFailure> {
    let Some(value) = args.get(name).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let numbers: Option<Vec<f64>> = value
        .as_array()
        .filter(|a| a.len() == 3)
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .filter(|n: &Vec<f64>| {
            n.len() == 3 && n.iter().all(|v| v.is_finite() && v.abs() <= 1.0e12)
        });
    match numbers {
        Some(n) => Ok(Some([n[0], n[1], n[2]])),
        None => Err(schema::invalid(name, "an array of three finite numbers")),
    }
}

struct LoadedManifest {
    file: PathBuf,
    relative: String,
    bytes: Vec<u8>,
    manifest: PartitionManifest,
}

fn load_manifest(
    cx: &ToolContext<'_>,
    args: &Map<String, Value>,
) -> Result<LoadedManifest, ToolFailure> {
    let file = cx.existing_file("manifest", args.get("manifest").unwrap_or(&Value::Null))?;
    let bytes = paths::read_bounded(&file, MAX_MANIFEST_BYTES)
        .map_err(|_| failure("file_too_large", "manifests are limited to 16 MiB"))?;
    let manifest = PartitionManifest::from_json(&bytes).map_err(|e| {
        failure("streaming_manifest_invalid", e.to_string())
            .with_hint("Create manifests with streaming_partition.")
    })?;
    let relative = cx.relative(&file);
    Ok(LoadedManifest {
        file,
        relative,
        bytes,
        manifest,
    })
}

fn plane_of(name: Option<&str>) -> GridPlane {
    if name == Some("xyz") {
        GridPlane::Xyz
    } else {
        GridPlane::Xz
    }
}

fn layer_suffix(layer: &str) -> String {
    if layer.is_empty() {
        String::new()
    } else {
        format!(".{layer}")
    }
}

fn cell_stem(key: CellKey, layer: &str) -> String {
    format!(
        "cell_{}_{}_{}{}",
        key.0[0],
        key.0[1],
        key.0[2],
        layer_suffix(layer)
    )
}

fn valid_layer(layer: &str) -> bool {
    !layer.is_empty()
        && layer.len() <= 64
        && layer
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}
