//! HLOD proxies: showing, hiding and the bounded proxy mesh cache.
use super::reconcile::despawn_owned;
use super::{Partition, StreamedCell};
use crate::runtime::{EntityLookup, ProjectResource};
use crate::world::streaming::component::WorldPartition;
use crate::{Components, GeometryOverride, MeshRenderer, SceneEntity, Transform};
use bevy_ecs::prelude::*;
use engine_streaming::{CellId, CellState, Source};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

/// Most proxies spawned per tick.
const HLOD_SPAWNS_PER_TICK: usize = 64;
const MAX_MESH_CACHE: usize = 256;

pub(super) fn remove_proxy(world: &mut World, partition: &mut Partition, id: CellId) {
    if let Some((entity_id, entity)) = partition.proxies.remove(&id) {
        despawn_owned(world, &entity_id, entity);
    }
}

fn spawn_proxy(
    world: &mut World,
    partition: &mut Partition,
    id: CellId,
    file: &str,
    origin: [f64; 3],
) {
    partition.mesh_clock += 1;
    let clock = partition.mesh_clock;
    let mesh = match partition.mesh_cache.get_mut(file) {
        Some((mesh, used)) => {
            *used = clock;
            mesh.clone()
        }
        None => {
            let root = world.resource::<ProjectResource>().0.root.clone();
            partition.stats.proxy_mesh_reads += 1;
            let loaded = crate::confined_file(&root, Path::new(file))
                .and_then(|path| crate::content::load_mesh(&path));
            match loaded {
                Ok(mesh) => {
                    let mesh = Arc::new(mesh);
                    evict_unshown_meshes(partition);
                    partition
                        .mesh_cache
                        .insert(file.to_owned(), (mesh.clone(), clock));
                    mesh
                }
                Err(error) => {
                    partition.bad_proxies.insert(id);
                    let label = partition.cell_label(id);
                    partition.note(world, format!("cell {label}: HLOD proxy `{file}`: {error}"));
                    return;
                }
            }
        }
    };
    let cell_origin = partition.streamer.grid().origin(id.key);
    let name = format!("hlod:{}:{}", partition.id, partition.cell_label(id));
    let transform = Transform {
        position: std::array::from_fn(|i| (cell_origin[i] - origin[i]) as f32),
        ..Transform::default()
    };
    let authored = SceneEntity {
        id: name.clone(),
        name: name.clone(),
        parent: None,
        components: Components {
            transform: Some(transform),
            mesh_renderer: Some(MeshRenderer {
                version: 1,
                mesh: String::new(),
                texture: None,
            }),
            ..Components::default()
        },
    };
    if world.resource::<EntityLookup>().0.contains_key(&name) {
        partition.bad_proxies.insert(id);
        return;
    }
    let entity = crate::runtime::spawn(world, &authored);
    let layer = partition.cells[&id].layer.clone();
    world.entity_mut(entity).insert((
        GeometryOverride(mesh),
        StreamedCell {
            partition: partition.id.clone(),
            key: id.key.0,
            layer,
            proxy: true,
        },
    ));
    partition.proxies.insert(id, (name, entity));
}

/// Makes room for one more cached proxy mesh by dropping least recently used entries, never
/// those of currently shown proxies (the cache may exceed its soft size only by shown proxies).
fn evict_unshown_meshes(partition: &mut Partition) {
    while partition.mesh_cache.len() >= MAX_MESH_CACHE {
        let shown: BTreeSet<&str> = partition
            .proxies
            .keys()
            .filter_map(|id| partition.cells.get(id)?.hlod.as_deref())
            .collect();
        let victim = partition
            .mesh_cache
            .iter()
            .filter(|(file, _)| !shown.contains(file.as_str()))
            .min_by_key(|(_, (_, used))| *used)
            .map(|(file, _)| file.clone());
        match victim {
            Some(file) => {
                partition.mesh_cache.remove(&file);
            }
            None => break,
        }
    }
}

/// Shows the proxies of cells that are not loaded (within `hlod_radius` of a source), at most
/// `hlod_max_proxies` of them, nearest to a source first, and hides the rest.
pub(super) fn sync_proxies(
    world: &mut World,
    partition: &mut Partition,
    component: &WorldPartition,
    sources: &[Source],
    origin: [f64; 3],
) {
    let mut wanted: Vec<(f64, CellId, String)> = Vec::new();
    for (id, cell) in &partition.cells {
        let Some(file) = cell.hlod.clone() else {
            continue;
        };
        if !component.hlod
            || !partition.streamer.layer_enabled(id.layer)
            || partition.streamer.state(*id) == Some(CellState::Loaded)
            || partition.bad_proxies.contains(id)
        {
            continue;
        }
        let distance = sources
            .iter()
            .map(|s| partition.streamer.grid().distance(s.position, id.key))
            .fold(f64::INFINITY, f64::min);
        if component.hlod_radius > 0.0 && distance > component.hlod_radius {
            continue;
        }
        wanted.push((distance, *id, file));
    }
    wanted.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    wanted.truncate(component.hlod_max_proxies as usize);
    let keep: BTreeSet<CellId> = wanted.iter().map(|(_, id, _)| *id).collect();
    let stale: Vec<CellId> = partition
        .proxies
        .keys()
        .filter(|id| !keep.contains(id))
        .copied()
        .collect();
    for id in stale {
        remove_proxy(world, partition, id);
    }
    let mut spawns = 0;
    for (_, id, file) in wanted {
        if spawns >= HLOD_SPAWNS_PER_TICK {
            break;
        }
        if !partition.proxies.contains_key(&id) {
            spawns += 1;
            spawn_proxy(world, partition, id, &file, origin);
        }
    }
}
