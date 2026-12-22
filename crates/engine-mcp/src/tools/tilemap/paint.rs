//! `tilemap_paint`: apply painting ops to a tilemap.
use super::{
    MAX_FILE, MAX_OPS, RectArg, apply_layer, check_expected_hash, decode, failure,
    load_tileset_arg, read_target, rewrite, target,
};
use crate::{
    config::AccessLevel,
    paths,
    registry::{ToolContext, ToolFailure, ToolOutcome, ToolResult},
    schema::{self, Args},
};
use engine_tilemap::{CellRect, TileId, Tilemap, Tileset};
use serde::Deserialize;
use serde_json::{Map, Value, json};

// ---- tilemap_paint ------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PaintOp {
    op: String,
    cell: Option<[i32; 2]>,
    rect: Option<RectArg>,
    tile: Option<TileId>,
    flags: Option<u8>,
    limit: Option<RectArg>,
    name: Option<String>,
    z_order: Option<i32>,
    visible: Option<bool>,
    opacity: Option<f32>,
}

fn op_failure(index: usize, op: &str, error: &engine_tilemap::Error) -> ToolFailure {
    ToolFailure::new(
        error.code(),
        format!("ops[{index}] ({op}): {}", error.message()),
    )
}

/// Applies one `set`, `erase`, `rect` or `flood` op to `layer`.
fn apply_cell_op(
    layer: &mut engine_tilemap::TileLayer,
    op: PaintOp,
    tileset: &Tileset,
    index: usize,
) -> Result<engine_tilemap::PaintReport, ToolFailure> {
    let flags = op.flags.unwrap_or(0);
    let need_cell = || {
        op.cell
            .ok_or_else(|| schema::invalid("ops", "a cell [x, y] for this op"))
    };
    let wrap = |e: engine_tilemap::Error| op_failure(index, &op.op, &e);
    Ok(match op.op.as_str() {
        "set" => {
            let tile = op
                .tile
                .ok_or_else(|| schema::invalid("ops", "a tile for set"))?;
            layer
                .set(need_cell()?, tile, flags, Some(tileset))
                .map_err(wrap)?
        }
        "erase" => layer.erase(need_cell()?, Some(tileset)).map_err(wrap)?,
        "rect" => {
            let rect = op
                .rect
                .ok_or_else(|| schema::invalid("ops", "a rect for rect"))?;
            let tile = op.tile.unwrap_or(0);
            layer
                .fill_rect(rect.into(), tile, flags, Some(tileset))
                .map_err(wrap)?
        }
        "flood" => {
            let tile = op
                .tile
                .ok_or_else(|| schema::invalid("ops", "a tile for flood"))?;
            layer
                .flood_fill(
                    need_cell()?,
                    tile,
                    flags,
                    op.limit.map(CellRect::from),
                    Some(tileset),
                )
                .map_err(wrap)?
        }
        _ => {
            return Err(schema::invalid(
                "ops",
                "op one of set, erase, rect, flood, layer",
            ));
        }
    })
}

pub(super) fn paint(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    cx.require(AccessLevel::Write)?;
    let a = Args(args);
    let project = cx.project()?;
    let file = target(cx, &project, "path", a.string("path")?)?;
    let tileset = load_tileset_arg(cx, &project, "tileset", a.string("tileset")?)?;
    let current = read_target(&file)?;
    check_expected_hash(args, &current)?;
    let mut map = Tilemap::from_json(&current, Some(&tileset)).map_err(failure)?;
    let ops: Vec<PaintOp> = decode(args.get("ops").unwrap_or(&Value::Null), "ops")?;
    if ops.is_empty() || ops.len() > MAX_OPS {
        return Err(schema::invalid("ops", "1 to 256 edits"));
    }
    let default_layer = a.optional_string("layer")?;
    let (mut changed, mut refreshed) = (0usize, 0usize);
    let mut dirty = std::collections::BTreeSet::new();
    let mut touched = std::collections::BTreeSet::new();
    for (index, op) in ops.into_iter().enumerate() {
        if op.op == "layer" {
            let name = op
                .name
                .as_deref()
                .ok_or_else(|| schema::invalid("ops", "a layer op with name"))?;
            if map.layer(name).is_none() {
                map.add_layer(name)
                    .map_err(|e| op_failure(index, &op.op, &e))?;
            }
            #[allow(clippy::expect_used)] // Invariant: added above if absent.
            let layer = map.layer_mut(name).expect("exists");
            apply_layer(layer, op.z_order, op.visible, op.opacity)?;
            continue;
        }
        let layer_name = default_layer.ok_or_else(|| schema::invalid("layer", "a layer name"))?;
        let layer = map.layer_mut(layer_name).ok_or_else(|| {
            ToolFailure::new(
                "unknown_layer",
                format!("layer {layer_name} does not exist"),
            )
            .with_hint("Create it with a `layer` op or tilemap_create.")
        })?;
        let report = apply_cell_op(layer, op, &tileset, index)?;
        changed += report.changed;
        refreshed += report.refreshed;
        dirty.extend(
            report
                .dirty_chunks
                .iter()
                .map(|c| (layer_name.to_owned(), *c)),
        );
        touched.insert(layer_name.to_owned());
    }
    let bytes = map.to_json().into_bytes();
    if bytes.len() as u64 > MAX_FILE {
        return Err(ToolFailure::new(
            "file_too_large",
            "document exceeds 16 MiB",
        ));
    }
    rewrite(&file, &bytes)?;
    let filled = default_layer
        .and_then(|name| map.layer(name))
        .map_or(0, |l| l.filled_cells());
    Ok(ToolResult::new(json!({
        "path": cx.relative(&file),
        "changed": changed,
        "refreshed": refreshed,
        "dirty_chunks": dirty.len(),
        "filled_cells": filled,
        "hash": paths::content_hash(&bytes),
    })))
}
