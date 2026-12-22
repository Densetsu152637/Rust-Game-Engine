//! `tilemap_create_tileset`, `tilemap_create` and `tilemap_define_rules`.
use super::{
    RectArg, apply_layer, check_expected_hash, decode, failure, host_failure, load_tileset_arg,
    publish_new, read_target, rewrite, target,
};
use crate::{
    config::AccessLevel,
    paths,
    registry::{ToolContext, ToolFailure, ToolOutcome, ToolResult},
    schema::{self, Args},
};
use engine_project::world::tilemap as host;
use engine_tilemap::{
    CellRect, CollisionKind, Rule, RuleTile, TileDef, TileId, Tilemap, Tileset, TilesetDocument,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

// ---- tilemap_create_tileset ---------------------------------------------------------------

pub(super) fn create_tileset(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    cx.require(AccessLevel::Write)?;
    let a = Args(args);
    let output = a.string("output")?;
    let texture = a.string("texture")?;
    let tile_size: [u32; 2] = decode(args.get("tile_size").unwrap_or(&Value::Null), "tile_size")?;
    let project = cx.project()?;
    let size = host::texture_size(&project, texture).map_err(host_failure)?;
    let mut doc =
        TilesetDocument::new(a.optional_string("name")?.unwrap_or(""), texture, tile_size);
    if let Some(tiles) = args.get("tiles").filter(|v| !v.is_null()) {
        doc.tiles = decode::<Vec<TileDef>>(tiles, "tiles")?;
    }
    if let Some(grid) = a.optional_object("grid")? {
        let grid_args = Args(grid);
        let first = grid_args.integer("first_id", 1, 16_777_215, 1)? as u32;
        let columns = grid_args.integer("columns", 1, 256, 0)? as u32;
        let rows = grid_args.integer("rows", 1, 256, 0)? as u32;
        if columns == 0 || rows == 0 {
            return Err(schema::invalid("grid", "columns and rows of at least 1"));
        }
        let pair = |name: &str| -> Result<[u32; 2], ToolFailure> {
            grid.get(name)
                .map_or(Ok([0, 0]), |v| decode(v, &format!("grid.{name}")))
        };
        let (offset, spacing) = (pair("offset")?, pair("spacing")?);
        let kind = match grid_args.one_of("collision", &["none", "full"])? {
            Some("full") => CollisionKind::Full,
            _ => CollisionKind::None,
        };
        for index in 0..columns * rows {
            let (column, row) = (index % columns, index / columns);
            doc.tiles.push(TileDef {
                id: first + index,
                name: String::new(),
                source: [
                    offset[0] + column * (tile_size[0] + spacing[0]),
                    offset[1] + row * (tile_size[1] + spacing[1]),
                    tile_size[0],
                    tile_size[1],
                ],
                collision: kind.clone(),
                properties: BTreeMap::new(),
            });
        }
    }
    if doc.tiles.is_empty() {
        return Err(schema::invalid("tiles", "tiles or a grid"));
    }
    let tileset = Tileset::from_document(doc).map_err(failure)?;
    tileset
        .validate_texture(size[0], size[1])
        .map_err(failure)?;
    let bytes = tileset.to_json().into_bytes();
    publish_new(cx, output, &bytes)?;
    Ok(ToolResult::new(json!({
        "path": output,
        "tiles": tileset.document().tiles.len(),
        "hash": paths::content_hash(&bytes),
        "asset": {"id":"choose-a-unique-tileset-id","kind":"tileset","path":output},
    })))
}

// ---- tilemap_create -----------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LayerArg {
    name: String,
    z_order: Option<i32>,
    visible: Option<bool>,
    opacity: Option<f32>,
}
pub(super) fn create_tilemap(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    cx.require(AccessLevel::Write)?;
    let a = Args(args);
    let output = a.string("output")?;
    let tileset_ref = a.string("tileset")?;
    let project = cx.project()?;
    let _ = load_tileset_arg(cx, &project, "tileset", tileset_ref)?;
    let bounds = match args.get("bounds").filter(|v| !v.is_null()) {
        Some(value) => CellRect::from(decode::<RectArg>(value, "bounds")?),
        None => CellRect::default(),
    };
    let mut map = Tilemap::new(bounds).map_err(failure)?;
    if let Some(layers) = args.get("layers").filter(|v| !v.is_null()) {
        let layers: Vec<LayerArg> = decode(layers, "layers")?;
        if layers.is_empty() {
            return Err(schema::invalid("layers", "at least one layer"));
        }
        map.remove_layer("ground");
        for layer in layers {
            let target = map.add_layer(&layer.name).map_err(failure)?;
            apply_layer(target, layer.z_order, layer.visible, layer.opacity)?;
        }
    }
    let bytes = map.to_json().into_bytes();
    publish_new(cx, output, &bytes)?;
    let names: Vec<_> = map.layers().iter().map(|l| l.name.clone()).collect();
    Ok(ToolResult::new(json!({
        "path": output,
        "layers": names,
        "hash": paths::content_hash(&bytes),
        "asset": {"id":"choose-a-unique-tilemap-id","kind":"tilemap","path":output},
        "component": {"engine.Tilemap":{"version":1,"data":{"tileset":tileset_ref,"map":"choose-a-unique-tilemap-id"}}},
    })))
}
// ---- tilemap_define_rules -----------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleArg {
    id: TileId,
    name: Option<String>,
    preset: Option<String>,
    first_tile: Option<TileId>,
    default_tile: Option<TileId>,
    #[serde(default)]
    connects: Vec<TileId>,
    #[serde(default)]
    rules: Vec<Rule>,
}

pub(super) fn define_rules(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    cx.require(AccessLevel::Write)?;
    let a = Args(args);
    let reference = a.string("path")?;
    let project = cx.project()?;
    let file = target(cx, &project, "path", reference)?;
    let current = read_target(&file)?;
    check_expected_hash(args, &current)?;
    let tileset = Tileset::from_json(&current).map_err(failure)?;
    let arg: RuleArg = decode(args.get("rule_tile").unwrap_or(&Value::Null), "rule_tile")?;
    let name = arg.name.as_deref().unwrap_or("");
    let mut rule = match (arg.preset.as_deref(), arg.first_tile) {
        (Some("blob47"), Some(first)) => RuleTile::blob47(arg.id, name, first),
        (Some("four_neighbour16"), Some(first)) => RuleTile::four_neighbour16(arg.id, name, first),
        (Some(_), None) => return Err(schema::invalid("rule_tile", "first_tile with a preset")),
        (Some(_), Some(_)) => {
            return Err(schema::invalid(
                "rule_tile",
                "preset blob47 or four_neighbour16",
            ));
        }
        (None, _) => {
            let default = arg
                .default_tile
                .ok_or_else(|| schema::invalid("rule_tile", "default_tile or a preset"))?;
            RuleTile::new(arg.id, name, default)
        }
    };
    if let Some(default) = arg.default_tile {
        rule.default_tile = default;
    }
    rule.connects = arg.connects;
    if !arg.rules.is_empty() {
        let mut combined = arg.rules;
        combined.append(&mut rule.rules);
        rule.rules = combined;
    }
    let (id, rules) = (rule.id, rule.rules.len());
    if rules == 0 {
        return Err(schema::invalid(
            "rule_tile",
            "a preset or at least one rule",
        ));
    }
    let mut updated = tileset;
    updated.set_rule_tile(rule).map_err(failure)?;
    let bytes = updated.to_json().into_bytes();
    rewrite(&file, &bytes)?;
    Ok(ToolResult::new(json!({
        "path": cx.relative(&file),
        "rule_tile": id,
        "rules": rules,
        "hash": paths::content_hash(&bytes),
    })))
}
