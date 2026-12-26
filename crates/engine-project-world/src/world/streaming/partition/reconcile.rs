//! Matching the runtime partitions to the world's `engine.WorldPartition` entities, and
//! despawning what a partition spawned.
use super::proxy::remove_proxy;
use super::{Partition, StreamedCell, StreamingRuntime};
use crate::Error;
use crate::runtime::{AuthoredId, EntityLookup, RuntimeLog};
use crate::world::streaming::component::WorldPartition;
use crate::world::streaming::status::{MAX_PARTITIONS, clip};
use bevy_ecs::prelude::*;
use engine_streaming::CellId;

fn discover(world: &mut World) -> Vec<(String, Entity, WorldPartition)> {
    let mut query = world.query::<(Entity, &WorldPartition, Option<&AuthoredId>)>();
    let mut found: Vec<_> = query
        .iter(world)
        .map(|(entity, component, id)| {
            (
                id.map_or_else(|| format!("entity:{}", entity.to_bits()), |a| a.id.clone()),
                entity,
                component.clone(),
            )
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Opens new partitions, reopens changed ones and tears down vanished ones.
pub(super) fn reconcile(world: &mut World, rt: &mut StreamingRuntime) {
    let found = discover(world);
    let current = |id: &str, entity: Entity, manifest: &str| {
        found
            .iter()
            .any(|(fid, fe, c)| fid == id && *fe == entity && c.manifest == manifest)
    };
    let stale: Vec<String> = rt
        .partitions
        .iter()
        .filter(|(id, p)| !current(id, p.entity, &p.manifest_id))
        .map(|(id, _)| id.clone())
        .collect();
    for id in stale {
        if let Some(mut partition) = rt.partitions.remove(&id) {
            teardown(world, &mut partition);
        }
    }
    rt.broken.retain(|id, (e, m)| current(id, *e, m));
    rt.errors.retain(|id, _| rt.broken.contains_key(id));
    for (id, entity, component) in found {
        if rt.partitions.contains_key(&id)
            || rt.broken.contains_key(&id)
            || component.manifest.is_empty()
        {
            continue;
        }
        let opened = if rt.partitions.len() >= MAX_PARTITIONS {
            Err(Error::new(
                "streaming.partition.limit",
                format!("at most {MAX_PARTITIONS} partitions stream at once"),
            ))
        } else {
            Partition::open(world, &id, entity, &component)
        };
        match opened {
            Ok(partition) => {
                rt.partitions.insert(id, partition);
            }
            Err(error) => {
                let message = clip(error.to_string());
                world
                    .resource_mut::<RuntimeLog>()
                    .0
                    .push(format!("streaming {id}: {message}"));
                rt.broken
                    .insert(id.clone(), (entity, component.manifest.clone()));
                rt.errors.insert(id, message);
            }
        }
    }
}

/// Despawns everything a partition owns that is still alive.
fn teardown(world: &mut World, partition: &mut Partition) {
    let ids: Vec<CellId> = partition.cells.keys().copied().collect();
    for id in ids {
        despawn_cell(world, partition, id);
    }
    let proxies: Vec<CellId> = partition
        .proxies
        .keys()
        .chain(partition.handoffs.keys())
        .copied()
        .collect();
    for id in proxies {
        remove_proxy(world, partition, id);
    }
}

/// Despawns an entity only when the lookup still points at the entity we spawned.
pub(super) fn despawn_owned(world: &mut World, id: &str, entity: Entity) {
    let owned = world.resource::<EntityLookup>().0.get(id) == Some(&entity);
    if owned {
        world.resource_mut::<EntityLookup>().0.remove(id);
    }
    if owned || world.get::<StreamedCell>(entity).is_some() {
        let _ = world.try_despawn(entity);
    }
}

pub(super) fn despawn_cell(world: &mut World, partition: &mut Partition, id: CellId) -> usize {
    let Some(cell) = partition.cells.get_mut(&id) else {
        return 0;
    };
    let spawned = std::mem::take(&mut cell.spawned);
    let count = spawned.len() + partition.handoffs.get(&id).map_or(0, Vec::len);
    for (entity_id, entity) in spawned {
        despawn_owned(world, &entity_id, entity);
    }
    count
}
