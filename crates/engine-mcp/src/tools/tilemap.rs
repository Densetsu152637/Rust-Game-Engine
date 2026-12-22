//! Tilemap authoring and queries over `tileset` and `tilemap` JSON assets; never executes game
//! code. Files are validated by the shared `engine-tilemap` model before they are written.
mod create;
mod paint;
mod read;

use self::{
    create::{create_tilemap, create_tileset, define_rules},
    paint::paint,
    read::{info, query},
};
use super::{Spec, tool};
use crate::{
    config::AccessLevel,
    paths,
    registry::{Annotations, Tool, ToolContext, ToolFailure},
    schema::{self, Args},
};
use engine_project::{Project, world::tilemap as host};
use engine_tilemap::{CellRect, Tilemap, Tileset};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_OPS: usize = 256;
const MAX_QUERY_CELLS: usize = 4096;

#[expect(
    clippy::too_many_lines,
    reason = "data table: one literal registry entry per tool"
)]
pub(super) fn tools() -> Vec<Box<dyn Tool>> {
    vec![
        tool(
            Spec {
                name: "tilemap_create_tileset",
                title: "Create tileset",
                description: "Write a new tileset JSON file for a project texture atlas: concrete tiles with atlas rectangles, collision (none, full, rect or polygon as cell fractions) and properties. Give explicit `tiles`, a regular `grid` that numbers tiles row-major from `first_id`, or both. Existing files are never overwritten. Returns the asset entry (kind tileset) to add to project.json; does not execute Rust.",
                input: schema::object(
                    vec![
                        (
                            "output",
                            schema::string(
                                "New project-relative .json file in an existing directory.",
                            ),
                        ),
                        (
                            "texture",
                            schema::string("Texture asset id holding the atlas."),
                        ),
                        ("name", schema::string("Display name of the tileset.")),
                        (
                            "tile_size",
                            int_vector(2, 1, 4096, "Nominal tile size [width, height] in pixels."),
                        ),
                        (
                            "tiles",
                            schema::array_of(
                                "Explicit tiles: {id, name?, source:[x,y,w,h], collision?, properties?}. collision is \"none\", \"full\", {\"rect\":{\"min\":[x,y],\"max\":[x,y]}} or {\"polygon\":{\"points\":[[x,y],...]}} in cell fractions 0..1.",
                                json!({"type":"object"}),
                                4096,
                            ),
                        ),
                        (
                            "grid",
                            described(
                                schema::object(
                                    vec![
                                        (
                                            "first_id",
                                            schema::integer(
                                                "Id of the first tile.",
                                                1,
                                                16_777_215,
                                                Some(1),
                                            ),
                                        ),
                                        (
                                            "columns",
                                            schema::integer("Tiles per row.", 1, 256, None),
                                        ),
                                        ("rows", schema::integer("Rows of tiles.", 1, 256, None)),
                                        (
                                            "offset",
                                            int_vector_unsigned(
                                                2,
                                                "Atlas offset [x, y] of the first tile in pixels.",
                                            ),
                                        ),
                                        (
                                            "spacing",
                                            int_vector_unsigned(
                                                2,
                                                "Gap [x, y] between tiles in pixels.",
                                            ),
                                        ),
                                        (
                                            "collision",
                                            schema::string_enum(
                                                "Collision of every grid tile.",
                                                &["none", "full"],
                                            ),
                                        ),
                                    ],
                                    &["columns", "rows"],
                                ),
                                "Regular grid of equal tiles of `tile_size`.",
                            ),
                        ),
                    ],
                    &["output", "texture", "tile_size"],
                ),
                output: schema::output(vec![
                    ("path", json!({"type":"string"})),
                    ("tiles", json!({"type":"integer"})),
                    ("hash", json!({"type":"string"})),
                    ("asset", json!({"type":"object"})),
                ]),
                annotations: Annotations::mutation(false, false),
                access: AccessLevel::Write,
            },
            create_tileset,
        ),
        tool(
            Spec {
                name: "tilemap_create",
                title: "Create tilemap",
                description: "Write a new, empty tilemap JSON file with bounded cell bounds and named layers (z order, visibility, opacity). The tileset is only checked to exist. Existing files are never overwritten. Returns the asset entry (kind tilemap) and an `engine.Tilemap` component snippet to place on an entity; does not execute Rust.",
                input: schema::object(
                    vec![
                        (
                            "output",
                            schema::string(
                                "New project-relative .json file in an existing directory.",
                            ),
                        ),
                        (
                            "tileset",
                            schema::string(
                                "Tileset asset id (or project-relative tileset file) this map will use.",
                            ),
                        ),
                        (
                            "bounds",
                            rect_schema(
                                "Cell bounds, min inclusive and max exclusive; at most 65536 cells per edge. Default -512..512 on both axes.",
                            ),
                        ),
                        (
                            "layers",
                            schema::array_of(
                                "Layers in order: {name, z_order?, visible?, opacity?}. Default one layer named ground.",
                                json!({"type":"object"}),
                                32,
                            ),
                        ),
                    ],
                    &["output", "tileset"],
                ),
                output: schema::output(vec![
                    ("path", json!({"type":"string"})),
                    ("layers", json!({"type":"array"})),
                    ("hash", json!({"type":"string"})),
                    ("asset", json!({"type":"object"})),
                    ("component", json!({"type":"object"})),
                ]),
                annotations: Annotations::mutation(false, false),
                access: AccessLevel::Write,
            },
            create_tilemap,
        ),
        tool(
            Spec {
                name: "tilemap_define_rules",
                title: "Define rule tile",
                description: "Add or replace a rule tile (autotiling) in an existing tileset file. Use preset `blob47` (47 tiles, ids first_tile..first_tile+46 in ascending reduced-mask order) or `four_neighbour16` (16 tiles, first_tile + N1/E2/S4/W8 mask), and/or custom `rules`: eight neighbour requirements [NW,N,NE,W,E,SW,S,SE] of any/this/not_this, an output tile and a transform (none, rotated, mirror_x, mirror_y, mirror_xy). Custom rules are tried before preset rules; the first match wins. The result is validated before the file is rewritten atomically.",
                input: schema::object(
                    vec![
                        (
                            "path",
                            schema::string("Existing tileset asset id or project-relative file."),
                        ),
                        expected_hash_schema(),
                        (
                            "rule_tile",
                            json!({"type":"object","description":"{id, name?, preset?, first_tile?, default_tile?, connects?:[tile ids], rules?:[{neighbours:[8], output, transform?}]}. default_tile is the tile shown when nothing matches (preset: first_tile)."}),
                        ),
                    ],
                    &["path", "rule_tile"],
                ),
                output: schema::output(vec![
                    ("path", json!({"type":"string"})),
                    ("rule_tile", json!({"type":"integer"})),
                    ("rules", json!({"type":"integer"})),
                    ("hash", json!({"type":"string"})),
                ]),
                annotations: Annotations::mutation(true, true),
                access: AccessLevel::Write,
            },
            define_rules,
        ),
        tool(
            Spec {
                name: "tilemap_paint",
                title: "Paint tilemap",
                description: "Apply up to 256 ordered edits to one layer of an existing tilemap file, all or nothing: `set` a cell, `erase` a cell, `rect` fill (min inclusive, max exclusive, tile 0 clears), `flood` fill the connected same-tile region (bounded to 65536 cells and the optional limit rectangle), or `layer` to create or update a layer. Rule tiles are validated against the tileset and re-resolve only the affected neighbours when queried or rendered. The file is rewritten atomically.",
                input: schema::object(
                    vec![
                        (
                            "path",
                            schema::string("Existing tilemap asset id or project-relative file."),
                        ),
                        expected_hash_schema(),
                        (
                            "tileset",
                            schema::string(
                                "Tileset asset id (or file) the map uses; tile ids are checked against it.",
                            ),
                        ),
                        (
                            "layer",
                            schema::string("Layer name for set/erase/rect/flood edits."),
                        ),
                        (
                            "ops",
                            schema::array_of(
                                "Edits: {op:set|erase|rect|flood|layer, cell?:[x,y], rect?:{min,max}, tile?, flags?, limit?:{min,max}, name?, z_order?, visible?, opacity?}. flags are orientation bits flip_x=1, flip_y=2, transpose=4.",
                                json!({"type":"object"}),
                                MAX_OPS,
                            ),
                        ),
                    ],
                    &["path", "tileset", "ops"],
                ),
                output: schema::output(vec![
                    ("path", json!({"type":"string"})),
                    ("changed", json!({"type":"integer"})),
                    ("refreshed", json!({"type":"integer"})),
                    ("dirty_chunks", json!({"type":"integer"})),
                    ("filled_cells", json!({"type":"integer"})),
                    ("hash", json!({"type":"string"})),
                ]),
                annotations: Annotations::mutation(true, true),
                access: AccessLevel::Write,
            },
            paint,
        ),
        tool(
            Spec {
                name: "tilemap_info",
                title: "Tilemap info",
                description: "Summarize a tileset or tilemap file (asset id or project-relative path): for a tileset its texture, tile and rule-tile counts, collision kinds and rule tiles; for a tilemap its bounds and per-layer z order, visibility, opacity, chunk and cell counts. Read-only.",
                input: schema::object(
                    vec![(
                        "path",
                        schema::string("Tileset or tilemap asset id, or project-relative file."),
                    )],
                    &["path"],
                ),
                output: schema::output(vec![
                    ("kind", json!({"type":"string"})),
                    ("details", json!({"type":"object"})),
                ]),
                annotations: Annotations::READ_ONLY,
                access: AccessLevel::Read,
            },
            info,
        ),
        tool(
            Spec {
                name: "tilemap_query",
                title: "Query tilemap",
                description: "Query one layer of a saved tilemap against its tileset using the same rule resolution as the runtime. mode `cell` returns the painted and displayed tile, orientation and properties at a cell; `rect` lists up to 4096 non-empty cells in a rectangle; `collision` returns the merged collision boxes (cell units) and outline loops the runtime would generate. Read-only.",
                input: schema::object(
                    vec![
                        (
                            "path",
                            schema::string("Tilemap asset id or project-relative file."),
                        ),
                        (
                            "tileset",
                            schema::string("Tileset asset id (or file) the map uses."),
                        ),
                        ("layer", schema::string("Layer name.")),
                        (
                            "mode",
                            schema::string_enum("What to return.", &["cell", "rect", "collision"]),
                        ),
                        (
                            "cell",
                            int_vector(2, -1_000_000, 1_000_000, "Cell [x, y] for mode cell."),
                        ),
                        (
                            "rect",
                            rect_schema(
                                "Cell rectangle for mode rect: min inclusive, max exclusive.",
                            ),
                        ),
                    ],
                    &["path", "tileset", "layer", "mode"],
                ),
                output: schema::output(vec![
                    ("mode", json!({"type":"string"})),
                    ("cell", json!({"type":"object"})),
                    ("cells", json!({"type":"array"})),
                    ("boxes", json!({"type":"array"})),
                    ("outlines", json!({"type":"array"})),
                ]),
                annotations: Annotations::READ_ONLY,
                access: AccessLevel::Read,
            },
            query,
        ),
    ]
}

fn described(mut schema: Value, description: &str) -> Value {
    schema["description"] = json!(description);
    schema
}
fn int_vector(n: usize, min: i64, max: i64, description: &str) -> Value {
    json!({"type":"array","minItems":n,"maxItems":n,"items":{"type":"integer","minimum":min,"maximum":max},"description":description})
}
fn int_vector_unsigned(n: usize, description: &str) -> Value {
    int_vector(n, 0, 1_000_000, description)
}
fn rect_schema(description: &str) -> Value {
    json!({"type":"object","description":description,"additionalProperties":false,
        "properties":{"min":int_vector(2,-1_000_000,1_000_000,"Inclusive minimum cell [x, y]."),
                      "max":int_vector(2,-1_000_000,1_000_000,"Exclusive maximum cell [x, y].")},
        "required":["min","max"]})
}

fn failure(error: engine_tilemap::Error) -> ToolFailure {
    ToolFailure::new(error.code(), error.message())
}
fn decode<T: serde::de::DeserializeOwned>(value: &Value, field: &str) -> Result<T, ToolFailure> {
    serde_json::from_value(value.clone())
        .map_err(|e| schema::invalid(field, &format!("valid tilemap data ({e})")))
}
fn host_failure(error: engine_project::Error) -> ToolFailure {
    ToolFailure::from(error)
}

/// Resolves an asset id or a project-relative file to an existing canonical file.
fn target(
    cx: &ToolContext<'_>,
    project: &Project,
    field: &str,
    value: &str,
) -> Result<PathBuf, ToolFailure> {
    if project.assets.contains_key(value) {
        return project.resolve_asset(value).map_err(host_failure);
    }
    cx.existing_file(field, &json!(value))
}
fn read_target(path: &Path) -> Result<Vec<u8>, ToolFailure> {
    let length = std::fs::metadata(path)
        .map_err(|e| host_failure(e.into()))?
        .len();
    if length > MAX_FILE {
        return Err(ToolFailure::new(
            "file_too_large",
            "document exceeds 16 MiB",
        ));
    }
    std::fs::read(path).map_err(|e| host_failure(e.into()))
}
/// Rejects the write when `expected_hash` is given and no longer matches `bytes`.
fn check_expected_hash(args: &Map<String, Value>, bytes: &[u8]) -> Result<(), ToolFailure> {
    if let Some(expected) = Args(args).optional_string("expected_hash")?
        && expected != paths::content_hash(bytes)
    {
        return Err(ToolFailure::new(
            "stale_hash",
            "the file changed since expected_hash was read",
        )
        .with_hint("Re-read it with tilemap_info and retry."));
    }
    Ok(())
}
fn expected_hash_schema() -> (&'static str, Value) {
    (
        "expected_hash",
        schema::string(
            "Optional content hash the file must still have (from a previous result or tilemap_info); a mismatch fails with stale_hash and writes nothing.",
        ),
    )
}
fn load_tileset_arg(
    cx: &ToolContext<'_>,
    project: &Project,
    field: &str,
    value: &str,
) -> Result<Tileset, ToolFailure> {
    if project.assets.contains_key(value) {
        return host::load_tileset(project, value)
            .map(|(tileset, _)| tileset)
            .map_err(host_failure);
    }
    let path = target(cx, project, field, value)?;
    Tileset::from_json(&read_target(&path)?).map_err(failure)
}
fn load_map_arg(path: &Path, tileset: &Tileset) -> Result<Tilemap, ToolFailure> {
    Tilemap::from_json(&read_target(path)?, Some(tileset)).map_err(failure)
}

/// Writes a new file next to existing directories; never replaces anything.
fn publish_new(cx: &ToolContext<'_>, output: &str, bytes: &[u8]) -> Result<(), ToolFailure> {
    let checked = paths::resolve_write_target(cx.root, output, "output")?;
    if checked.exists
        || checked.needs_directories
        || checked.path.extension().and_then(|s| s.to_str()) != Some("json")
    {
        return Err(schema::invalid(
            "output",
            "a new .json file in an existing project directory",
        ));
    }
    if bytes.len() as u64 > MAX_FILE {
        return Err(ToolFailure::new(
            "file_too_large",
            "document exceeds 16 MiB",
        ));
    }
    let parent = checked
        .path
        .parent()
        .ok_or_else(|| schema::invalid("output", "a project file"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| host_failure(e.into()))?;
    file.write_all(bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|e| host_failure(e.into()))?;
    let target = paths::resolve_write_target(cx.root, output, "output")?;
    let mut attempt = 0u64;
    loop {
        match file.persist_noclobber(&target.path) {
            Ok(_) => return Ok(()),
            Err(error)
                if error.error.kind() == std::io::ErrorKind::PermissionDenied && attempt < 8 =>
            {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(5 * attempt));
                file = error.file;
            }
            Err(error) => {
                return Err(host_failure(engine_project::Error::new(
                    "tilemap.publish",
                    error.error.to_string(),
                )));
            }
        }
    }
}
fn rewrite(path: &Path, bytes: &[u8]) -> Result<(), ToolFailure> {
    paths::atomic_write(path, bytes).map_err(|e| host_failure(e.into()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RectArg {
    min: [i32; 2],
    max: [i32; 2],
}
impl From<RectArg> for CellRect {
    fn from(rect: RectArg) -> Self {
        CellRect::new(rect.min, rect.max)
    }
}

fn apply_layer(
    layer: &mut engine_tilemap::TileLayer,
    z_order: Option<i32>,
    visible: Option<bool>,
    opacity: Option<f32>,
) -> Result<(), ToolFailure> {
    if let Some(z) = z_order {
        layer.z_order = z;
    }
    if let Some(v) = visible {
        layer.visible = v;
    }
    if let Some(o) = opacity {
        if !(0.0..=1.0).contains(&o) {
            return Err(schema::invalid("opacity", "a number from 0 to 1"));
        }
        layer.opacity = o;
    }
    Ok(())
}
