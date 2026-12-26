//! `streaming_hlod`: merge each cell's static meshes into one simplified proxy.
use super::{
    LoadedManifest, MAX_HLOD_CELLS, MAX_LISTED, MAX_SKIPPED, cell_stem, failure, load_manifest,
    number,
};
use crate::{
    config::AccessLevel,
    paths,
    registry::{ToolContext, ToolFailure, ToolOutcome, ToolResult},
    schema::{self, Args},
};
use engine_mesh_lod::{HlodCluster, HlodInstance, HlodOptions, MeshData, build_hlod};
use engine_project::content::{Mesh, Vertex};
use engine_project::{Project, SceneEntity};
use engine_streaming::{HlodProxy, ManifestCell, PartitionManifest};
use glam::{Mat4, Quat, Vec2, Vec3};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn to_mesh_data(mesh: &Mesh) -> Result<MeshData, ToolFailure> {
    let positions: Vec<Vec3> = mesh
        .vertices
        .iter()
        .map(|v| Vec3::from(v.position))
        .collect();
    let mut data = MeshData::new(positions, mesh.indices.clone());
    if mesh.normals.len() == mesh.vertices.len() && !mesh.normals.is_empty() {
        data = data.with_normals(mesh.normals.iter().map(|n| Vec3::from(*n)).collect());
    }
    data = data.with_uvs(mesh.vertices.iter().map(|v| Vec2::from(v.uv)).collect());
    data.validate()
        .map_err(|e| failure("streaming_mesh_invalid", e.to_string()))?;
    Ok(data)
}

fn from_mesh_data(data: &MeshData) -> Mesh {
    let uv = |i: usize| data.uvs.as_ref().map_or([0.0; 2], |u| u[i].to_array());
    Mesh {
        uv2: vec![],
        normals: data
            .normals
            .as_ref()
            .map(|n| n.iter().map(|v| v.to_array()).collect())
            .unwrap_or_default(),
        vertices: data
            .positions
            .iter()
            .enumerate()
            .map(|(i, p)| Vertex {
                position: p.to_array(),
                uv: uv(i),
                color: [1.0; 4],
            })
            .collect(),
        indices: data.indices.clone(),
    }
}

/// Matrix of an entity within its cell: its own transform composed with its parents'.
fn local_matrix(
    entities: &[SceneEntity],
    index: &BTreeMap<&str, usize>,
    start: usize,
) -> Option<Mat4> {
    let mut matrix = Mat4::IDENTITY;
    let mut current = start;
    for _ in 0..=entities.len() {
        let entity = &entities[current];
        let t = entity.components.transform.clone().unwrap_or_default();
        let local = Mat4::from_scale_rotation_translation(
            Vec3::from(t.scale),
            Quat::from_array(t.rotation).normalize(),
            Vec3::from(t.position),
        );
        matrix = local * matrix;
        match &entity.parent {
            None => return Some(matrix),
            Some(parent) => current = *index.get(parent.as_str())?,
        }
    }
    None
}

/// The distinct static meshes of a cell and their placements within it.
fn cell_instances(
    cx: &ToolContext<'_>,
    project: &Project,
    cell: &ManifestCell,
    mesh_cache: &mut BTreeMap<String, Option<MeshData>>,
) -> Result<(Vec<MeshData>, Vec<HlodInstance>), ToolFailure> {
    let scene =
        engine_project::load_scene(cx.root, Path::new(&cell.file)).map_err(ToolFailure::from)?;
    let index: BTreeMap<&str, usize> = scene
        .entities
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.as_str(), i))
        .collect();
    let mut meshes: Vec<MeshData> = Vec::new();
    let mut mesh_slot: BTreeMap<String, usize> = BTreeMap::new();
    let mut instances = Vec::new();
    for (i, entity) in scene.entities.iter().enumerate() {
        let Some(renderer) = &entity.components.mesh_renderer else {
            continue;
        };
        if renderer.mesh.is_empty() {
            continue;
        }
        let Some(matrix) = local_matrix(&scene.entities, &index, i) else {
            continue;
        };
        if !mesh_cache.contains_key(&renderer.mesh) {
            let data = project
                .require_asset(&renderer.mesh, "mesh")
                .ok()
                .and_then(|asset| engine_project::confined_file(&project.root, &asset.path).ok())
                .and_then(|path| engine_project::content::load_mesh(&path).ok())
                .and_then(|mesh| to_mesh_data(&mesh).ok());
            mesh_cache.insert(renderer.mesh.clone(), data);
        }
        let Some(Some(data)) = mesh_cache.get(&renderer.mesh) else {
            continue;
        };
        let slot = *mesh_slot.entry(renderer.mesh.clone()).or_insert_with(|| {
            meshes.push(data.clone());
            meshes.len() - 1
        });
        instances.push(HlodInstance {
            mesh: slot,
            transform: matrix,
        });
    }
    Ok((meshes, instances))
}

/// One mesh holding every cluster proxy, and the source triangle count.
fn merge_clusters(clusters: &[HlodCluster]) -> (MeshData, usize) {
    let mut merged = MeshData::new(Vec::new(), Vec::new());
    let mut source_triangles = 0usize;
    for cluster in clusters {
        source_triangles += cluster.merged_triangles;
        let base = merged.positions.len() as u32;
        merged.positions.extend_from_slice(&cluster.proxy.positions);
        merged
            .indices
            .extend(cluster.proxy.indices.iter().map(|i| i + base));
    }
    (merged, source_triangles)
}

/// Writes the proxy meshes and then the updated manifest.
fn write_proxies(
    cx: &ToolContext<'_>,
    outputs: &[(String, Vec<u8>)],
    bytes: &[u8],
    file: &Path,
    new_bytes: &[u8],
) -> Result<(), ToolFailure> {
    // Proxy files named by the current manifest may be replaced; anything else must be new.
    let owned: BTreeSet<String> = bytes_owned_proxies(&PartitionManifest::from_json(bytes).ok());
    for (path, _) in outputs {
        let target = paths::resolve_write_target(cx.root, path, "manifest")?;
        if target.exists && !owned.contains(path) {
            return Err(failure(
                "streaming_target_exists",
                format!("`{path}` exists and is not a proxy of this manifest"),
            ));
        }
    }
    if outputs.iter().any(|(path, _)| {
        paths::resolve_write_target(cx.root, path, "manifest")
            .map(|t| t.needs_directories)
            .unwrap_or(false)
    }) {
        let first = &outputs[0].0;
        let target = paths::resolve_write_target(cx.root, first, "manifest")?;
        let parent = target
            .path
            .parent()
            .ok_or_else(|| schema::invalid("manifest", "a project file"))?;
        std::fs::create_dir_all(parent)
            .map_err(|e| ToolFailure::from(engine_project::Error::from(e)))?;
    }
    for (path, output) in outputs {
        let target = paths::resolve_write_target(cx.root, path, "manifest")?;
        paths::atomic_write(&target.path, output).map_err(|e| {
            failure(
                "io_error",
                format!("`{path}` could not be written: {}", e.kind()),
            )
        })?;
    }
    paths::atomic_write(file, new_bytes).map_err(|e| {
        failure(
            "io_error",
            format!("the manifest could not be written: {}", e.kind()),
        )
    })?;
    Ok(())
}

/// `hlod/` next to the manifest.
fn proxy_directory(relative: &str) -> String {
    let directory = Path::new(relative)
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    if directory.is_empty() {
        "hlod".to_owned()
    } else {
        format!("{directory}/hlod")
    }
}

pub(super) fn hlod(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    cx.require(AccessLevel::Write)?;
    let a = Args(args);
    let ratio = number(args, "proxy_ratio", 1.0e-6, 1.0, Some(0.1))?;
    let max_triangles = a.integer("max_proxy_triangles", 1, 65_536, 2048)? as usize;
    let dry_run = a.boolean("dry_run", false)?;
    let expected = a.optional_string("expected_hash")?;
    let LoadedManifest {
        file,
        relative,
        bytes,
        mut manifest,
    } = load_manifest(cx, args)?;
    let previous_hash = paths::content_hash(&bytes);
    if let Some(expected) = expected
        && expected != previous_hash
    {
        return Err(failure(
            "revision_conflict",
            "the manifest changed since the supplied expected_hash",
        )
        .with_hint("Re-read it with streaming_info and retry."));
    }
    if manifest.cells.len() > MAX_HLOD_CELLS {
        return Err(failure(
            "streaming_too_many_cells",
            format!("at most {MAX_HLOD_CELLS} cells per call"),
        ));
    }
    let project = cx.project()?;
    let proxy_dir = proxy_directory(&relative);
    let options = HlodOptions {
        max_cluster_extent: f32::MAX / 4.0,
        max_cluster_instances: usize::MAX,
        proxy_ratio: ratio as f32,
        max_proxy_triangles: max_triangles,
        ..HlodOptions::default()
    };

    let mut mesh_cache: BTreeMap<String, Option<MeshData>> = BTreeMap::new();
    let mut summaries = Vec::new();
    let mut skipped = Vec::new();
    let (mut total_source, mut total_proxy) = (0usize, 0usize);
    let mut outputs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut updated: Vec<(usize, HlodProxy)> = Vec::new();
    for (position, cell) in manifest.cells.iter().enumerate() {
        let name = cell_stem(cell.key, &cell.layer);
        let (meshes, instances) = cell_instances(cx, &project, cell, &mut mesh_cache)?;
        if instances.is_empty() {
            skipped.push(json!({"cell": name, "reason": "no static meshes"}));
            continue;
        }
        let clusters = build_hlod(&meshes, &instances, &options)
            .map_err(|e| failure("streaming_hlod_failed", format!("cell {name}: {e}")))?;
        let (merged, source_triangles) = merge_clusters(&clusters);
        let triangles = merged.triangle_count();
        if triangles == 0 {
            skipped.push(json!({"cell": name, "reason": "empty proxy"}));
            continue;
        }
        let mesh = from_mesh_data(&merged);
        let output = serde_json::to_vec(&mesh)
            .map_err(|e| ToolFailure::from(engine_project::Error::from(e)))?;
        let path = format!("{proxy_dir}/{name}.mesh.json");
        total_source += source_triangles;
        total_proxy += triangles;
        summaries.push(
            json!({"cell": name, "file": path, "source_triangles": source_triangles,
            "triangles": triangles, "bytes": output.len()}),
        );
        updated.push((
            position,
            HlodProxy {
                file: path.clone(),
                triangles: triangles as u32,
                source_triangles: source_triangles as u32,
                levels: Vec::new(),
            },
        ));
        outputs.push((path, output));
    }
    for (position, proxy) in &updated {
        manifest.cells[*position].hlod = Some(proxy.clone());
    }
    let new_bytes = manifest.to_json().into_bytes();
    let new_hash = paths::content_hash(&new_bytes);
    let mut result = json!({
        "manifest": relative, "previous_hash": previous_hash, "hash": new_hash, "saved": !dry_run,
        "built": outputs.len(), "skipped": skipped.iter().take(MAX_SKIPPED).collect::<Vec<_>>(),
        "source_triangles": total_source, "proxy_triangles": total_proxy,
        "proxies": summaries.iter().take(MAX_LISTED).collect::<Vec<_>>(),
    });
    if dry_run {
        return Ok(ToolResult::new(result));
    }

    write_proxies(cx, &outputs, &bytes, &file, &new_bytes)?;
    result["saved"] = json!(true);
    Ok(ToolResult::new(result))
}

fn bytes_owned_proxies(manifest: &Option<PartitionManifest>) -> BTreeSet<String> {
    manifest
        .iter()
        .flat_map(|m| m.cells.iter())
        .filter_map(|c| c.hlod.as_ref().map(|h| h.file.clone()))
        .collect()
}
