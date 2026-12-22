//! The pre-simulation tick hook: stale state removal, generation and re-projection.
use super::MAX_FOLIAGES;
use super::generation::{generate, ground_label, load_asset_mode, reexpress, reproject};
use super::state::{Foliages, State, log, owner_id};
use crate::Result;
use crate::runtime::AuthoredId;
use crate::world::foliage::component::{FoliageComponent, FoliageGenerated, FoliageMode};
use crate::world::foliage::ground;
use bevy_ecs::prelude::*;

fn sorted_owners(world: &mut World) -> Vec<Entity> {
    let mut owners: Vec<(String, Entity)> = crate::walk::with::<FoliageComponent>(world)
        .filter(|e| e.contains::<FoliageComponent>())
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

/// Records why `entity` has no usable foliage state, logging each distinct reason once.
fn fail(world: &mut World, entity: Entity, label: &str, message: String) {
    let known = world
        .resource::<Foliages>()
        .failures
        .get(&entity)
        .is_some_and(|m| *m == message);
    if !known {
        log(world, label, &message);
        world
            .resource_mut::<Foliages>()
            .failures
            .insert(entity, message);
    }
}

fn remove_stale(world: &mut World, owners: &[Entity]) {
    world
        .resource_mut::<Foliages>()
        .failures
        .retain(|e, _| owners.contains(e));
    let stale: Vec<Entity> = world
        .resource::<Foliages>()
        .states
        .keys()
        .filter(|e| !owners.contains(e))
        .copied()
        .collect();
    for entity in stale {
        if let Some(mut state) = world.resource_mut::<Foliages>().states.remove(&entity) {
            state.cpu.clear(world);
        }
    }
    let orphans: Vec<Entity> = {
        let foliages = world.resource::<Foliages>();
        crate::walk::with::<FoliageGenerated>(world)
            .filter(|e| {
                e.get::<FoliageGenerated>()
                    .is_some_and(|g| !foliages.states.contains_key(&g.owner))
            })
            .map(|e| e.id())
            .collect()
    };
    for entity in orphans {
        world.despawn(entity);
    }
}

fn sync_one(
    world: &mut World,
    entity: Entity,
    id: &str,
    component: &FoliageComponent,
    state: &mut State,
    rebased: bool,
) {
    let key = component.generation_key();
    let ground = ground::resolve(world, component);
    let ground_key = ground
        .as_ref()
        .map(|g| g.key.clone())
        .map_err(|e| e.to_string());
    if rebased && ground_key.is_ok() && state.ground_key.as_ref().is_some_and(|k| k.is_ok()) {
        // The terrain matrix or surface changed with the origin, not its content: keep the
        // translated instances instead of regenerating them in the new frame.
        state.ground_key = Some(ground_key.clone());
    }
    let key_changed = state.applied.as_ref() != Some(&key);
    let ground_changed = state.ground_key.as_ref() != Some(&ground_key);
    if !key_changed && !ground_changed {
        return;
    }
    state.applied = Some(key);
    state.ground_key = Some(ground_key);
    state.ground_label = match &ground {
        Ok(_) => ground_label(component),
        Err(e) => format!("{} ({e})", ground_label(component)),
    };
    state.attempts += 1;
    let result = match component.mode {
        FoliageMode::Generated => generate(world, entity, component, ground, state),
        FoliageMode::Asset => {
            let loaded = if key_changed {
                load_asset_mode(world, component, state)
            } else {
                Ok(())
            };
            // A freshly loaded asset holds absolute positions: bring them into the current
            // frame before they are projected onto the (local-frame) ground.
            loaded
                .and_then(|()| reexpress(world, state).map(|_| ()))
                .map(|()| {
                    if let Ok(g) = &ground {
                        reproject(state, g);
                    }
                })
        }
    };
    match result {
        Ok(()) => state.diagnostics.clear(),
        Err(error) => {
            log(world, id, &error.to_string());
            state.diagnostics = vec![error.to_string()];
        }
    }
}

/// Generates, loads and re-projects foliage. Runs from `world::pre_simulation`, after the
/// terrain service, so an edit made by a script reaches the foliage on the next tick.
///
/// # Errors
///
/// Never fails at present: a foliage entity that cannot be served is logged and reported by
/// [`failure`](super::failure) or in its status diagnostics.
pub fn sync_foliage(world: &mut World) -> Result<()> {
    if !world.contains_resource::<Foliages>() {
        return Ok(());
    }
    let owners = sorted_owners(world);
    remove_stale(world, &owners);
    for entity in owners {
        let Some(component) = world.get::<FoliageComponent>(entity).cloned() else {
            continue;
        };
        let id = match owner_id(world, entity) {
            Ok(id) => id,
            Err(error) => {
                let label = format!("entity:{}", entity.to_bits());
                fail(world, entity, &label, error.to_string());
                continue;
            }
        };
        let known = world.resource::<Foliages>().states.contains_key(&entity);
        if !known && world.resource::<Foliages>().states.len() >= MAX_FOLIAGES {
            let message = format!("foliage.capacity: At most {MAX_FOLIAGES} foliage entities");
            fail(world, entity, &id, message);
            continue;
        }
        world.resource_mut::<Foliages>().failures.remove(&entity);
        let mut state = world
            .resource_mut::<Foliages>()
            .states
            .remove(&entity)
            .unwrap_or_else(State::new);
        let rebased = reexpress(world, &mut state);
        if let Err(error) = component.validate() {
            if state.diagnostics != [error.to_string()] {
                log(world, &id, &error.to_string());
                state.diagnostics = vec![error.to_string()];
            }
        } else {
            let rebased = rebased.as_ref().is_ok_and(|r| *r);
            sync_one(world, entity, &id, &component, &mut state, rebased);
        }
        // A freshly loaded asset holds absolute positions.
        if let Err(error) = rebased.and_then(|_| reexpress(world, &mut state)) {
            log(world, &id, &error.to_string());
            state.diagnostics = vec![error.to_string()];
        }
        world
            .resource_mut::<Foliages>()
            .states
            .insert(entity, state);
    }
    Ok(())
}
