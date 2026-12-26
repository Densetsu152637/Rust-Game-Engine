//! Render-only handoffs when a selected proxy cannot be installed this tick.
use super::reconcile::despawn_owned;
use super::{Partition, StreamedCell};
use crate::rendering3d::{MeshLightmap, MeshMaterial};
use crate::runtime::{AuthoredId, EntityLookup};
use crate::{GeometryOverride, MeshRenderer, Parent, Transform};
use bevy_ecs::prelude::*;
use engine_streaming::CellId;
use std::collections::BTreeMap;

/// Reuse the old mesh tree without allocating new entities or leaving any game components.
/// Private IDs release the scene's authored names immediately for the next load.
pub(super) fn retain_visuals(world: &mut World, partition: &mut Partition, id: CellId) {
    let Some(cell) = partition.cells.get_mut(&id) else {
        return;
    };
    let mut names = BTreeMap::new();
    let lookup = world.resource::<EntityLookup>();
    for (name, entity) in &cell.spawned {
        if lookup.get(name) != Some(*entity) || world.get::<StreamedCell>(*entity).is_none() {
            continue;
        }
        let mut private = format!("hlod-handoff:{}", entity.to_bits());
        while lookup.get(&private).is_some() {
            private.push('_');
        }
        names.insert(name.clone(), private);
    }
    let mut retained = Vec::with_capacity(names.len());
    for (old, entity) in std::mem::take(&mut cell.spawned) {
        let Some(name) = names.get(&old) else {
            despawn_owned(world, &old, entity);
            continue;
        };
        let mut visual = world.entity_mut(entity);
        visual.retain::<(
            Transform,
            Parent,
            MeshRenderer,
            MeshMaterial,
            MeshLightmap,
            GeometryOverride,
            StreamedCell,
        )>();
        if let Some(mut parent) = visual.get_mut::<Parent>()
            && let Some(new_parent) = names.get(&parent.0)
        {
            parent.0.clone_from(new_parent);
        }
        if let Some(mut marker) = visual.get_mut::<StreamedCell>() {
            marker.proxy = true;
        }
        visual.insert(AuthoredId {
            id: name.clone(),
            name: name.clone(),
        });
        let mut lookup = world.resource_mut::<EntityLookup>();
        lookup.0.remove(&old);
        lookup.0.insert(name.clone(), entity);
        retained.push((name.clone(), entity));
    }
    if !retained.is_empty() {
        partition.handoffs.insert(id, retained);
    }
}

pub(super) fn release_visuals(world: &mut World, partition: &mut Partition, id: CellId) {
    if let Some(retained) = partition.handoffs.remove(&id) {
        for (name, entity) in retained {
            despawn_owned(world, &name, entity);
        }
    }
}
