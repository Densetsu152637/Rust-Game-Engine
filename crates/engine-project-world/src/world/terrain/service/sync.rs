//! The pre-simulation tick hook: stale state removal, loading, colliders and PCG surfaces.
use super::colliders::sync_collision;
use super::state::{
    Terrains, component, despawn_generated, ensure_loaded, owner_id, put_state, record_failure,
    take_state,
};
use super::surfaces::sync_surface;
use crate::Result;
use crate::runtime::AuthoredId;
use crate::world::pcg::PcgSurfaceRegistry;
use crate::world::terrain::component::{TerrainComponent, TerrainGenerated};
use bevy_ecs::prelude::*;
use std::collections::BTreeSet;

fn sorted_owners(world: &mut World) -> Vec<Entity> {
    let mut owners: Vec<(String, Entity)> = crate::walk::with::<TerrainComponent>(world)
        .filter(|e| e.contains::<TerrainComponent>())
        .map(|e| {
            (
                e.get::<AuthoredId>()
                    .map(|a| a.id.clone())
                    .unwrap_or_default(),
                e.id(),
            )
        })
        .collect();
    owners.sort();
    owners.into_iter().map(|(_, e)| e).collect()
}

fn remove_stale(world: &mut World, owners: &[Entity]) {
    let stale: Vec<Entity> = world
        .resource::<Terrains>()
        .states
        .keys()
        .filter(|e| !owners.contains(e))
        .copied()
        .collect();
    for entity in stale {
        if let Some(mut state) = world.resource_mut::<Terrains>().states.remove(&entity) {
            despawn_generated(world, &mut state);
            if let Some((name, ..)) = state.surface
                && let Some(mut registry) = world.get_resource_mut::<PcgSurfaceRegistry>()
            {
                registry.remove(&name);
            }
        }
    }
    let orphans: Vec<Entity> = {
        let terrains = world.resource::<Terrains>();
        crate::walk::with::<TerrainGenerated>(world)
            .filter(|e| {
                e.get::<TerrainGenerated>()
                    .is_some_and(|g| !terrains.states.contains_key(&g.owner))
            })
            .map(|e| e.id())
            .collect()
    };
    for entity in orphans {
        world.despawn(entity);
    }
}

/// Loads one terrain and syncs its collider tiles and PCG surface.
fn sync_one(world: &mut World, entity: Entity, claimed: &mut BTreeSet<String>) -> Result<()> {
    ensure_loaded(world, entity)?;
    let component = component(world, entity)?;
    let owner = owner_id(world, entity)?;
    let mut state = take_state(world, entity);
    let result = sync_collision(world, entity, &owner, &component, &mut state)
        .and_then(|_| sync_surface(world, entity, &component, &mut state, claimed));
    put_state(world, entity, state);
    result
}

/// Loads terrains, rebuilds dirty collider tiles and refreshes PCG surfaces. Runs from
/// `world::pre_simulation` so edits made by scripts this tick reach physics in the same step.
/// A terrain that cannot be served (capacity, bad asset, no authored id) is skipped and
/// reported by [`failure`](super::failure); it never fails the tick.
///
/// # Errors
///
/// Never fails at present.
///
/// # Panics
///
/// When other code despawned a generated collider entity that this call updates.
pub fn sync_terrains(world: &mut World) -> Result<()> {
    if !world.contains_resource::<Terrains>() {
        return Ok(());
    }
    let owners = sorted_owners(world);
    remove_stale(world, &owners);
    {
        let mut terrains = world.resource_mut::<Terrains>();
        terrains.failures.retain(|e, _| owners.contains(e));
        terrains.render_failures.retain(|e, _| owners.contains(e));
    }
    let mut claimed = BTreeSet::new();
    for entity in owners {
        let result = sync_one(world, entity, &mut claimed);
        record_failure(world, entity, false, result);
    }
    Ok(())
}
