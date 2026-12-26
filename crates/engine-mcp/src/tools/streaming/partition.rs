//! `streaming_partition`: split a scene into cell documents and a manifest.
use super::{
    MAX_CELL_FILES, MAX_LISTED, MAX_SKIPPED, STRIP_CHUNK, cell_stem, failure, number, plane_of,
    valid_layer, vec3,
};
use crate::tools::{navigation, scene};
use crate::{
    config::AccessLevel,
    paths,
    registry::{ToolContext, ToolFailure, ToolOutcome, ToolResult},
    schema::{self, Args},
};
use engine_project::world::streaming::{LAYER_NAME, PARTITION_NAME, SOURCE_NAME};
use engine_project::{EditOperation, Scene, SceneDocument, SceneEntity};
use engine_streaming::{CellKey, Grid, GridPlane, ManifestCell, PartitionManifest};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

struct Skipped {
    id: String,
    reason: &'static str,
}

fn is_anchor(entity: &SceneEntity) -> bool {
    let c = &entity.components;
    c.camera3d.is_some()
        || c.camera_2d.is_some()
        || c.custom.contains_key(PARTITION_NAME)
        || c.custom.contains_key(SOURCE_NAME)
}

fn layer_of(entity: &SceneEntity) -> Result<String, ToolFailure> {
    let Some(value) = entity.components.custom.get(LAYER_NAME) else {
        return Ok(String::new());
    };
    let layer = value
        .data
        .get("layer")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if layer.is_empty() || valid_layer(layer) {
        Ok(layer.to_owned())
    } else {
        Err(failure(
            "streaming_layer_invalid",
            format!(
                "entity `{}` has layer `{layer}`; layer names are 1-64 characters of [A-Za-z0-9_-]",
                entity.id
            ),
        ))
    }
}

struct PartitionRequest<'a> {
    cell_size: f64,
    plane: GridPlane,
    origin: [f64; 3],
    exclude: BTreeSet<&'a str>,
    strip: bool,
    dry_run: bool,
    expected: Option<&'a str>,
    output_dir: &'a str,
    grid: Grid,
}

fn partition_request<'a>(
    cx: &ToolContext<'_>,
    args: &'a Map<String, Value>,
) -> Result<PartitionRequest<'a>, ToolFailure> {
    let a = Args(args);
    let cell_size = number(args, "cell_size", 1.0, 1.0e7, None)?;
    let plane = plane_of(a.one_of("plane", &["xz", "xyz"])?);
    let origin = vec3(args, "origin_offset")?.unwrap_or([0.0; 3]);
    let exclude: BTreeSet<&str> = a
        .string_array("exclude")?
        .unwrap_or_default()
        .into_iter()
        .collect();
    let strip = a.boolean("strip", false)?;
    let dry_run = a.boolean("dry_run", false)?;
    let expected = a.optional_string("expected_revision")?;
    if strip && expected.is_none() {
        return Err(schema::invalid(
            "expected_revision",
            "supplied together with `strip`",
        ));
    }
    let output_dir = a.string("output_dir")?.trim_end_matches('/');
    let grid = Grid::new(cell_size, plane).map_err(|e| schema::invalid("cell_size", &e.0))?;
    // Reject unusable destinations before any work.
    paths::resolve_write_target(
        cx.root,
        &format!("{output_dir}/partition.json"),
        "output_dir",
    )?;
    Ok(PartitionRequest {
        cell_size,
        plane,
        origin,
        exclude,
        strip,
        dry_run,
        expected,
        output_dir,
        grid,
    })
}

/// Entity indices per (cell, data layer).
type Cells = BTreeMap<(CellKey, String), Vec<usize>>;

struct Grouping {
    cells: Cells,
    skipped: Vec<Skipped>,
    kept: usize,
}

/// Groups every entity under the root of its parent chain and assigns the groups to cells.
fn group_cells(scene: &Scene, request: &PartitionRequest<'_>) -> Result<Grouping, ToolFailure> {
    let PartitionRequest {
        origin,
        exclude,
        grid,
        ..
    } = request;
    let index: BTreeMap<&str, usize> = scene
        .entities
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.as_str(), i))
        .collect();
    let root_of = |start: usize| -> Option<usize> {
        let mut current = start;
        for _ in 0..=scene.entities.len() {
            match &scene.entities[current].parent {
                None => return Some(current),
                Some(parent) => current = *index.get(parent.as_str())?,
            }
        }
        None
    };
    let mut members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut unplaced: BTreeSet<usize> = BTreeSet::new();
    for (i, _) in scene.entities.iter().enumerate() {
        match root_of(i) {
            Some(root) => members.entry(root).or_default().push(i),
            None => {
                unplaced.insert(i);
            }
        }
    }

    let mut skipped: Vec<Skipped> = unplaced
        .iter()
        .map(|i| Skipped {
            id: scene.entities[*i].id.clone(),
            reason: "broken parent chain",
        })
        .collect();
    let mut cells: BTreeMap<(CellKey, String), Vec<usize>> = BTreeMap::new();
    let mut kept = unplaced.len();
    for (root, group) in &members {
        let root_entity = &scene.entities[*root];
        let reason = if exclude.contains(root_entity.id.as_str())
            || group
                .iter()
                .any(|i| exclude.contains(scene.entities[*i].id.as_str()))
        {
            Some("excluded")
        } else if group.iter().any(|i| is_anchor(&scene.entities[*i])) {
            Some("camera, partition or streaming source")
        } else if root_entity.components.transform.is_none() {
            Some("no Transform")
        } else {
            None
        };
        if let Some(reason) = reason {
            kept += group.len();
            skipped.extend(group.iter().map(|i| Skipped {
                id: scene.entities[*i].id.clone(),
                reason,
            }));
            continue;
        }
        let position = root_entity
            .components
            .transform
            .as_ref()
            .map(|t| t.position)
            .unwrap_or_default();
        let absolute: [f64; 3] = std::array::from_fn(|i| origin[i] + f64::from(position[i]));
        let layer = layer_of(root_entity)?;
        cells
            .entry((grid.key_of(absolute), layer))
            .or_default()
            .extend(group.iter().copied());
    }
    for group in cells.values_mut() {
        group.sort_unstable();
    }
    if cells.len() > MAX_CELL_FILES {
        return Err(failure(
            "streaming_too_many_cells",
            format!(
                "the scene spans {} cells; the limit is {MAX_CELL_FILES} per call. Use a larger cell_size",
                cells.len()
            ),
        ));
    }
    Ok(Grouping {
        cells,
        skipped,
        kept,
    })
}

/// The manifest and the cell documents (path, bytes) for `cells`.
type Built = (PartitionManifest, Vec<(String, Vec<u8>)>);

fn cell_documents(
    scene: &Scene,
    cells: &Cells,
    request: &PartitionRequest<'_>,
) -> Result<Built, ToolFailure> {
    let mut manifest = PartitionManifest::new(request.cell_size, request.plane);
    let mut documents: Vec<(String, Vec<u8>)> = Vec::new();
    for ((key, layer), group) in cells {
        let cell_origin = request.grid.origin(*key);
        let entities: Vec<SceneEntity> = group
            .iter()
            .map(|i| {
                let mut entity = scene.entities[*i].clone();
                if entity.parent.is_none()
                    && let Some(transform) = entity.components.transform.as_mut()
                {
                    for (axis, position) in transform.position.iter_mut().enumerate() {
                        *position = (request.origin[axis] + f64::from(*position)
                            - cell_origin[axis]) as f32;
                    }
                }
                entity
            })
            .collect();
        let stem = cell_stem(*key, layer);
        let document = Scene {
            schema: 1,
            baked_lights: None,
            id: stem.clone(),
            entities,
            source: PathBuf::new(),
        };
        let bytes = serde_json::to_vec_pretty(&document)
            .map_err(|e| ToolFailure::from(engine_project::Error::from(e)))?;
        let file = format!("{}/{stem}.json", request.output_dir);
        manifest.cells.push(ManifestCell {
            key: *key,
            layer: layer.clone(),
            file: file.clone(),
            entities: group.len() as u32,
            bytes: bytes.len() as u64,
            hlod: None,
        });
        documents.push((file, bytes));
    }
    manifest
        .validate()
        .map_err(|e| failure("streaming_manifest_invalid", e.to_string()))?;
    Ok((manifest, documents))
}

/// Every target must be new.
fn require_new_targets(
    cx: &ToolContext<'_>,
    documents: &[(String, Vec<u8>)],
    dir_manifest: &str,
) -> Result<(), ToolFailure> {
    for path in documents
        .iter()
        .map(|(p, _)| p.as_str())
        .chain([dir_manifest])
    {
        let target = paths::resolve_write_target(cx.root, path, "output_dir")?;
        if target.exists {
            return Err(failure(
                "streaming_target_exists",
                format!("`{path}` already exists; choose an empty output_dir"),
            ));
        }
    }
    Ok(())
}

/// The scene without the moved entities, and its new revision; not yet saved.
fn stripped_scene(
    loaded: &scene::Loaded,
    cells: &Cells,
) -> Result<(SceneDocument, String), ToolFailure> {
    let scene = &loaded.scene;
    let mut document = SceneDocument::for_scene(&loaded.project, loaded.scene.clone());
    let mut revision = loaded.revision.clone();
    let ids: Vec<String> = cells
        .values()
        .flatten()
        .map(|i| scene.entities[*i].id.clone())
        .collect();
    for chunk in ids.chunks(STRIP_CHUNK) {
        let operations = chunk
            .iter()
            .map(|id| EditOperation::DeleteEntity {
                entity_id: id.clone(),
            })
            .collect();
        revision = document
            .apply(EditOperation::Batch { operations }, &revision)
            .map_err(ToolFailure::from)?;
    }
    Ok((document, revision))
}

/// Writes the cell files and then the manifest, removing the cell files on failure.
fn publish_cells(
    cx: &ToolContext<'_>,
    documents: &[(String, Vec<u8>)],
    dir_manifest: &str,
    manifest_bytes: &[u8],
) -> Result<(), ToolFailure> {
    let mut written: Vec<&str> = Vec::new();
    let outcome = (|| -> Result<(), ToolFailure> {
        for (file, bytes) in documents {
            navigation::publish_new_file(cx, file, bytes, "streaming.publish")?;
            written.push(file);
        }
        navigation::publish_new_file(cx, dir_manifest, manifest_bytes, "streaming.publish")
    })();
    if let Err(error) = outcome {
        for file in written {
            if let Ok(target) = paths::resolve_write_target(cx.root, file, "output_dir") {
                let _ = std::fs::remove_file(target.path);
            }
        }
        return Err(error);
    }
    Ok(())
}

pub(super) fn partition(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    cx.require(AccessLevel::Write)?;
    let request = partition_request(cx, args)?;
    let loaded = scene::load(cx, args)?;
    if let Some(expected) = request.expected
        && loaded.revision != expected
    {
        return Err(failure(
            "revision_conflict",
            "the scene changed since the supplied expected_revision",
        )
        .with_hint("Re-read the scene with scene_inspect and retry with its revision."));
    }
    let scene = &loaded.scene;

    let Grouping {
        cells,
        skipped,
        kept,
    } = group_cells(scene, &request)?;
    let moved: usize = cells.values().map(Vec::len).sum();

    // Build the documents.
    let output_dir = request.output_dir;
    let dry_run = request.dry_run;
    let dir_manifest = format!("{output_dir}/partition.json");
    let (manifest, documents) = cell_documents(scene, &cells, &request)?;
    let manifest_bytes = manifest.to_json().into_bytes();
    let hash = paths::content_hash(&manifest_bytes);
    require_new_targets(cx, &documents, &dir_manifest)?;

    let sample: Vec<Value> = manifest
        .cells
        .iter()
        .take(MAX_LISTED)
        .map(|c| json!({"key": c.key, "layer": c.layer, "file": c.file, "entities": c.entities, "bytes": c.bytes}))
        .collect();
    let mut result = json!({
        "manifest": dir_manifest, "hash": hash, "written": !dry_run,
        "cells": manifest.cells.len(), "moved_entities": moved, "kept_entities": kept,
        "skipped": skipped.iter().take(MAX_SKIPPED)
            .map(|s| json!({"id": s.id, "reason": s.reason})).collect::<Vec<_>>(),
        "sample": sample,
        "asset": {"id": "choose-a-unique-partition-id", "kind": "partition", "path": dir_manifest},
    });

    // Prepare the stripped scene before touching the disk so an error leaves nothing behind.
    let stripped = if request.strip && !dry_run {
        Some(stripped_scene(&loaded, &cells)?)
    } else {
        None
    };

    if dry_run {
        return Ok(ToolResult::new(result));
    }
    ensure_directory(cx, output_dir, &dir_manifest)?;
    publish_cells(cx, &documents, &dir_manifest, &manifest_bytes)?;
    if let Some((mut document, revision)) = stripped {
        let saved = document.save(&revision).map_err(ToolFailure::from)?;
        result["revision"] = json!(saved);
        result["stripped"] = json!(moved);
    }
    Ok(ToolResult::new(result))
}

/// Creates the (single, validated) directory that will hold the manifest.
fn ensure_directory(cx: &ToolContext<'_>, dir: &str, manifest: &str) -> Result<(), ToolFailure> {
    let target = paths::resolve_write_target(cx.root, manifest, "output_dir")?;
    if target.needs_directories {
        let parent = target
            .path
            .parent()
            .ok_or_else(|| schema::invalid("output_dir", "a project directory"))?;
        // `resolve_write_target` proved every existing component is a real directory inside
        // the root; only the missing tail is created.
        std::fs::create_dir_all(parent)
            .map_err(|e| ToolFailure::from(engine_project::Error::from(e)))?;
        if paths::resolve_existing_dir(cx.root, dir).is_none() {
            return Err(schema::invalid("output_dir", "a project directory"));
        }
    }
    Ok(())
}
