//! HLOD proxies: showing, hiding and the bounded proxy mesh cache.
mod cache;
mod codec;
mod storage;

pub use cache::{ProxyCache, ProxyCacheStats};

use super::handoff::{release_visuals, retain_visuals};
use super::reconcile::despawn_owned;
use super::{Partition, StreamedCell};
use crate::content::Mesh;
use crate::runtime::{EntityLookup, ProjectResource};
use crate::world::streaming::component::WorldPartition;
use crate::{Components, GeometryOverride, MeshRenderer, SceneEntity, Transform};
use bevy_ecs::prelude::*;
use engine_streaming::{CellId, CellState, Source};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

/// Most proxies spawned per tick.
pub(super) const HLOD_SPAWNS_PER_TICK: usize = 64;
const MAX_MESH_CACHE: usize = 256;

pub(super) fn remove_proxy(world: &mut World, partition: &mut Partition, id: CellId) {
    release_visuals(world, partition, id);
    if let Some((entity_id, entity, _)) = partition.proxies.remove(&id) {
        despawn_owned(world, &entity_id, entity);
    }
}

fn load_proxy(
    world: &mut World,
    partition: &mut Partition,
    id: CellId,
    level: usize,
) -> Option<Arc<Mesh>> {
    let file = partition.cells[&id].hlod.as_ref()?.level_file(level);
    let loaded = if world.contains_resource::<ProxyCache>() {
        partition.mesh_cache.clear();
        partition.stats.proxy_mesh_reads += 1;
        let root = world.resource::<ProjectResource>().0.root.clone();
        let cell = &partition.cells[&id];
        world.resource_mut::<ProxyCache>().load(
            &root,
            Path::new(&cell.file),
            cell.hlod.as_ref()?,
            level,
        )
    } else {
        partition.mesh_clock += 1;
        let clock = partition.mesh_clock;
        if let Some(mesh) = cache::lookup(&mut partition.mesh_cache, file, clock) {
            return Some(mesh);
        }
        let root = &world.resource::<ProjectResource>().0.root;
        partition.stats.proxy_mesh_reads += 1;
        crate::confined_file(root, Path::new(file))
            .and_then(|path| crate::content::load_mesh(&path))
            .map(Arc::new)
    };
    match loaded {
        Ok(mesh) => {
            if !world.contains_resource::<ProxyCache>() {
                let key = file.to_owned();
                evict_unshown_meshes(partition);
                partition
                    .mesh_cache
                    .insert(key, (mesh.clone(), partition.mesh_clock));
            }
            Some(mesh)
        }
        Err(error) => {
            partition.failed_levels.insert((id, level));
            let label = partition.cell_label(id);
            let diagnostic = format!("cell {label}: HLOD proxy `{file}`: {error}");
            partition.note(world, diagnostic);
            None
        }
    }
}

fn show_proxy(
    world: &mut World,
    partition: &mut Partition,
    id: CellId,
    level: usize,
    origin: [f64; 3],
) {
    let Some(mesh) = load_proxy(world, partition, id, level) else {
        // A failed replacement leaves the displayed geometry intact. On first
        // exposure try the legacy file before giving up coverage.
        if level != 0
            && !partition.proxies.contains_key(&id)
            && !partition.failed_levels.contains(&(id, 0))
        {
            show_proxy(world, partition, id, 0, origin);
        }
        return;
    };
    if let Some((_, entity, current)) = partition.proxies.get_mut(&id) {
        if let Ok(mut shown) = world.get_entity_mut(*entity) {
            shown.insert(GeometryOverride(mesh));
            *current = level;
            return;
        }
        partition.proxies.remove(&id);
    }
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
    partition.proxies.insert(id, (name, entity, level));
    release_visuals(world, partition, id);
}

/// Makes room for one more cached proxy mesh by dropping least recently used entries, never
/// those of currently shown proxies (the cache may exceed its soft size only by shown proxies).
fn evict_unshown_meshes(partition: &mut Partition) {
    while partition.mesh_cache.len() >= MAX_MESH_CACHE {
        let shown: BTreeSet<&str> = partition
            .proxies
            .iter()
            .filter_map(|(id, (_, _, level))| {
                Some(partition.cells.get(id)?.hlod.as_ref()?.level_file(*level))
            })
            .collect();
        if cache::evict(&mut partition.mesh_cache, |key| shown.contains(key)).is_none() {
            break;
        }
    }
}

enum Phase {
    Reservation,
    Display,
}

fn wanted_proxies(
    partition: &Partition,
    component: &WorldPartition,
    sources: &[Source],
    phase: Phase,
) -> Vec<(f64, CellId, usize)> {
    let mut wanted = Vec::new();
    for (id, cell) in &partition.cells {
        let Some(proxy) = &cell.hlod else {
            continue;
        };
        let state = partition.streamer.state(*id);
        // Loading cells may finish before display, freeing slots for outgoing cells.
        if matches!(phase, Phase::Reservation) && state == Some(CellState::Loading) {
            continue;
        }
        if !component.hlod
            || !partition.streamer.layer_enabled(id.layer)
            || state == Some(CellState::Loaded)
            || (partition.bad_proxies.contains(id)
                && !partition.handoffs.contains_key(id)
                && state != Some(CellState::Unloading))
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
        let shown = partition.proxies.get(id).map(|entry| entry.2);
        let requested = proxy.select_level(
            partition.streamer.grid(),
            id.key,
            &partition.proxy_views,
            shown,
        );
        let level = if partition.failed_levels.contains(&(*id, requested)) {
            shown.unwrap_or(0)
        } else {
            requested
        };
        // A missing file cannot consume a visibility slot on its own. Keep any
        // existing handoff eligible for a different level as the view changes.
        if shown.is_none()
            && !partition.handoffs.contains_key(id)
            && state != Some(CellState::Unloading)
            && partition.failed_levels.contains(&(*id, level))
        {
            continue;
        }
        wanted.push((distance, *id, level));
    }
    wanted.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    wanted.truncate(component.hlod_max_proxies as usize);
    wanted
}

/// Reserve the tick budget for cells losing their near representation first.
/// The exclusive tick unloads their gameplay before any other system observes them.
pub(super) fn reserve_proxies(
    world: &mut World,
    partition: &mut Partition,
    component: &WorldPartition,
    sources: &[Source],
    origin: [f64; 3],
) -> usize {
    let mut budget = HLOD_SPAWNS_PER_TICK;
    let candidates = wanted_proxies(partition, component, sources, Phase::Reservation);
    for (_, id, level) in candidates {
        if partition.streamer.state(id) != Some(CellState::Unloading) {
            continue;
        }
        if budget > 0 && !partition.failed_levels.contains(&(id, level)) {
            show_proxy(world, partition, id, level, origin);
            budget -= 1;
        }
        if !partition.proxies.contains_key(&id) {
            retain_visuals(world, partition, id);
        }
    }
    budget
}

/// Reconcile coverage after near loads finish, spending only the remaining budget.
pub(super) fn sync_proxies(
    world: &mut World,
    partition: &mut Partition,
    component: &WorldPartition,
    sources: &[Source],
    origin: [f64; 3],
    budget: usize,
) {
    let mut wanted = wanted_proxies(partition, component, sources, Phase::Display);
    let keep: BTreeSet<CellId> = wanted.iter().map(|(_, id, _)| *id).collect();
    let stale: Vec<CellId> = partition
        .proxies
        .keys()
        .chain(partition.handoffs.keys())
        .filter(|id| !keep.contains(id))
        .copied()
        .collect();
    for id in stale {
        remove_proxy(world, partition, id);
    }
    // Fill gaps before spending the remaining tick budget on detail changes.
    wanted.retain(|(_, id, level)| {
        !partition.failed_levels.contains(&(*id, *level))
            && partition
                .proxies
                .get(id)
                .is_none_or(|entry| entry.2 != *level)
    });
    wanted.sort_by_key(|(_, id, _)| partition.proxies.contains_key(id));
    for (_, id, level) in wanted.into_iter().take(budget) {
        show_proxy(world, partition, id, level, origin);
    }
}
