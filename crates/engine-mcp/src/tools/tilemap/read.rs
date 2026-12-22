//! `tilemap_info` and `tilemap_query`.
use super::{
    MAX_QUERY_CELLS, RectArg, decode, failure, load_map_arg, load_tileset_arg, read_target, target,
};
use crate::{
    paths,
    registry::{ToolContext, ToolFailure, ToolOutcome, ToolResult},
    schema::{self, Args},
};
use engine_tilemap::{CellRect, CollisionKind, Tilemap, Tileset, collision};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

// ---- tilemap_info -------------------------------------------------------------------------

pub(super) fn info(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    let project = cx.project()?;
    let file = target(cx, &project, "path", Args(args).string("path")?)?;
    let bytes = read_target(&file)?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|e| ToolFailure::new("tilemap.malformed", e.to_string()))?;
    if value.get("tiles").is_some() {
        let tileset = Tileset::from_json(&bytes).map_err(failure)?;
        let doc = tileset.document();
        let mut kinds = BTreeMap::<&str, usize>::new();
        for tile in &doc.tiles {
            let kind = match tile.collision {
                CollisionKind::None => "none",
                CollisionKind::Full => "full",
                CollisionKind::Rect { .. } => "rect",
                CollisionKind::Polygon { .. } => "polygon",
                _ => "other",
            };
            *kinds.entry(kind).or_default() += 1;
        }
        let rule_tiles: Vec<_> = doc
            .rule_tiles
            .iter()
            .map(|r| {
                json!({"id":r.id,"name":r.name,"default_tile":r.default_tile,
                    "rules":r.rules.len(),"connects":r.connects})
            })
            .collect();
        return Ok(ToolResult::new(json!({"kind":"tileset","details":{
            "name":doc.name,"texture":doc.texture,"tile_size":doc.tile_size,
            "tiles":doc.tiles.len(),"collision":kinds,"rule_tiles":rule_tiles,
            "hash":paths::content_hash(&bytes)}})));
    }
    let map = Tilemap::from_json(&bytes, None).map_err(failure)?;
    let layers: Vec<_> = map
        .layers()
        .iter()
        .map(|l| {
            json!({"name":l.name,"z_order":l.z_order,"visible":l.visible,"opacity":l.opacity,
                "chunks":l.chunk_keys().len(),"cells":l.filled_cells()})
        })
        .collect();
    Ok(ToolResult::new(json!({"kind":"tilemap","details":{
        "bounds":{"min":map.bounds().min,"max":map.bounds().max},
        "layers":layers,"hash":paths::content_hash(&bytes)}})))
}

// ---- tilemap_query ------------------------------------------------------------------------

pub(super) fn query(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    let a = Args(args);
    let project = cx.project()?;
    let file = target(cx, &project, "path", a.string("path")?)?;
    let tileset = load_tileset_arg(cx, &project, "tileset", a.string("tileset")?)?;
    let map = load_map_arg(&file, &tileset)?;
    let layer_name = a.string("layer")?;
    let layer = map.layer(layer_name).ok_or_else(|| {
        ToolFailure::new(
            "unknown_layer",
            format!("layer {layer_name} does not exist"),
        )
    })?;
    let describe = |cell: engine_tilemap::Cell| {
        let concrete = tileset.concrete(cell.shown);
        json!({"tile":cell.tile,"flags":cell.flags,"shown":cell.shown,"shown_flags":cell.shown_flags,
            "name":concrete.map(|t| t.name.clone()),
            "collision":concrete.map(|t| &t.collision),
            "properties":concrete.map(|t| &t.properties)})
    };
    match a.one_of("mode", &["cell", "rect", "collision"])? {
        Some("cell") => {
            let cell: [i32; 2] = decode(args.get("cell").unwrap_or(&Value::Null), "cell")?;
            let mut result = describe(layer.get(cell));
            result["cell"] = json!(cell);
            Ok(ToolResult::new(json!({"mode":"cell","cell":result})))
        }
        Some("rect") => {
            let rect: RectArg = decode(args.get("rect").unwrap_or(&Value::Null), "rect")?;
            let rect = CellRect::from(rect);
            let mut cells = Vec::new();
            'outer: for key in layer.chunk_keys() {
                for (pos, cell) in layer.chunk_cells(key) {
                    if rect.contains(pos) {
                        if cells.len() >= MAX_QUERY_CELLS {
                            break 'outer;
                        }
                        let mut entry = describe(cell);
                        entry["cell"] = json!(pos);
                        cells.push(entry);
                    }
                }
            }
            cells.sort_by_key(|c| (c["cell"][1].as_i64(), c["cell"][0].as_i64()));
            Ok(ToolResult::new(json!({"mode":"rect","cells":cells})))
        }
        Some("collision") => {
            let boxes: Vec<_> = collision::collision_boxes(layer, &tileset)
                .into_iter()
                .map(|b| json!({"min":b.min,"max":b.max}))
                .collect();
            let outlines = collision::collision_outlines(layer, &tileset);
            Ok(ToolResult::new(
                json!({"mode":"collision","boxes":boxes,"outlines":outlines}),
            ))
        }
        _ => Err(schema::invalid("mode", "one of cell, rect, collision")),
    }
}
