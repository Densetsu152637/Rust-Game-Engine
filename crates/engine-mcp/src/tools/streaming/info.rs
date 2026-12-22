//! `streaming_info`: summarise a manifest and answer what would load at a point.
use super::{LoadedManifest, MAX_LISTED, failure, load_manifest, number, vec3};
use crate::{
    paths,
    registry::{ToolContext, ToolOutcome, ToolResult},
    schema::Args,
};
use engine_streaming::{GridPlane, ManifestCell};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub(super) fn info(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    let a = Args(args);
    let offset = a.integer("offset", 0, 10_000_000, 0)? as usize;
    let limit = a.integer("limit", 1, 256, MAX_LISTED as u64)? as usize;
    let position = vec3(args, "position")?;
    let radius = number(args, "radius", 0.0, 1.0e9, Some(0.0))?;
    let LoadedManifest {
        relative,
        bytes,
        manifest,
        ..
    } = load_manifest(cx, args)?;
    let grid = manifest
        .grid()
        .map_err(|e| failure("streaming_manifest_invalid", e.to_string()))?;

    let mut layers: BTreeMap<&str, (usize, u64, u64)> = BTreeMap::new();
    let (mut entities, mut total_bytes, mut hlod_cells) = (0u64, 0u64, 0usize);
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    let mut missing = Vec::new();
    for cell in &manifest.cells {
        let layer = layers.entry(cell.layer.as_str()).or_default();
        layer.0 += 1;
        layer.1 += u64::from(cell.entities);
        layer.2 += cell.bytes;
        entities += u64::from(cell.entities);
        total_bytes += cell.bytes;
        hlod_cells += usize::from(cell.hlod.is_some());
        for (axis, key) in cell.key.0.iter().enumerate() {
            lo[axis] = lo[axis].min(*key);
            hi[axis] = hi[axis].max(*key);
        }
        let present = paths::resolve_existing_file(cx.root, &cell.file).is_some();
        let proxy_present = cell
            .hlod
            .as_ref()
            .is_none_or(|h| paths::resolve_existing_file(cx.root, &h.file).is_some());
        if (!present || !proxy_present) && missing.len() < MAX_LISTED {
            missing.push(json!({"key": cell.key, "layer": cell.layer,
                "file": if present { cell.hlod.as_ref().map(|h| h.file.clone()).unwrap_or_default() } else { cell.file.clone() }}));
        }
    }
    let cell_json = |cell: &ManifestCell, distance: Option<f64>| {
        let mut value = json!({"key": cell.key, "layer": cell.layer, "file": cell.file,
            "entities": cell.entities, "bytes": cell.bytes,
            "hlod": cell.hlod.as_ref().map(|h| json!({"file": h.file, "triangles": h.triangles, "source_triangles": h.source_triangles}))});
        if let Some(d) = distance {
            value["distance"] = json!((d * 1000.0).round() / 1000.0);
        }
        value
    };
    let mut sorted: Vec<&ManifestCell> = manifest.cells.iter().collect();
    sorted.sort_by(|x, y| (x.key, &x.layer).cmp(&(y.key, &y.layer)));
    let page: Vec<Value> = sorted
        .iter()
        .skip(offset)
        .take(limit)
        .map(|c| cell_json(c, position.map(|p| grid.distance(p, c.key))))
        .collect();
    let mut result = json!({
        "manifest": relative, "hash": paths::content_hash(&bytes),
        "cell_size": manifest.cell_size,
        "plane": if manifest.plane == GridPlane::Xyz { "xyz" } else { "xz" },
        "cell_count": manifest.cells.len(), "entities": entities, "bytes": total_bytes,
        "layers": layers.iter().map(|(name, (cells, ents, b))|
            json!({"name": name, "cells": cells, "entities": ents, "bytes": b})).collect::<Vec<_>>(),
        "hlod_cells": hlod_cells,
        "bounds": if manifest.cells.is_empty() { Value::Null } else { json!({"min": lo, "max": hi}) },
        "missing_files": missing,
        "cells": page, "offset": offset,
        "truncated": offset + limit < sorted.len(),
    });
    if let Some(p) = position {
        let mut within: Vec<(f64, &ManifestCell)> = manifest
            .cells
            .iter()
            .map(|c| (grid.distance(p, c.key), c))
            .filter(|(d, _)| *d <= radius)
            .collect();
        within.sort_by(|x, y| {
            x.0.total_cmp(&y.0)
                .then((x.1.key, &x.1.layer).cmp(&(y.1.key, &y.1.layer)))
        });
        result["within_count"] = json!(within.len());
        result["within"] = Value::Array(
            within
                .iter()
                .take(limit)
                .map(|(d, c)| cell_json(c, Some(*d)))
                .collect(),
        );
    }
    Ok(ToolResult::new(result))
}
