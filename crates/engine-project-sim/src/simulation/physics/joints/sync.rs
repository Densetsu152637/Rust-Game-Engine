//! Mirrors authored joints into the engine-physics worlds and checks them against the scene.
use super::bad;
use super::config::Config;
use super::world::Sim;
use crate::Result;
use crate::simulation::physics::{Bodies, Dimension, Fractured};
use bevy_ecs::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

/// Joint entity as the engine-physics joint ID.
pub(super) fn joint_id(entity: Entity) -> u64 {
    entity.to_bits()
}
fn endpoint(world: &World, own: Entity, id: &Option<String>) -> Option<Entity> {
    match id.as_deref() {
        None => Some(own),
        Some(id) => crate::services::find_entity(world, id),
    }
}
/// Resolved body entities of a joint, if both exist.
fn ends<C: Config>(world: &World, entity: Entity, config: &C) -> Option<(Entity, Entity)> {
    let (a, b) = config.ends();
    Some((
        endpoint(world, entity, a)?,
        endpoint(world, entity, &Some(b.clone()?))?,
    ))
}

/// A joint currently mirrored into engine-physics.
pub(super) struct Live<C> {
    pub(super) config: C,
    pub(super) first: Entity,
    pub(super) second: Entity,
    /// The joint broke. engine-physics keeps only the last 1024 break records, so the project
    /// remembers the break itself: a broken joint stays broken until its component is edited,
    /// even after its record was evicted.
    pub(super) broken: bool,
}
fn structure<C: Config>(config: &C) -> C {
    let mut copy = config.clone();
    copy.strip_tunables();
    copy
}

/// Mirrors every authored joint of one dimension into its engine-physics world. A joint whose
/// endpoint has no body (a body that is not simulated, or that fractured) is removed; a joint
/// that does not fit in the joint table is "starved" until room appears.
pub(super) fn sync_dimension<S: Sim>(
    sim: &mut S,
    bodies: &Bodies,
    live: &mut BTreeMap<Entity, Live<S::Cfg>>,
    starved: (&mut BTreeSet<Entity>, &mut usize),
    world: &World,
) -> Result<()> {
    let gone: Vec<Entity> = live
        .keys()
        .filter(|e| world.get::<S::Cfg>(**e).is_none())
        .copied()
        .collect();
    for entity in gone {
        sim.delete(joint_id(entity));
        live.remove(&entity);
    }
    for entity_ref in crate::walk::with::<S::Cfg>(world) {
        let entity = entity_ref.id();
        let Some(config) = entity_ref.get::<S::Cfg>() else {
            continue;
        };
        let id = joint_id(entity);
        let ready = ends(world, entity, config)
            .filter(|(a, b)| a != b && S::has_body(bodies, *a) && S::has_body(bodies, *b));
        let Some((first, second)) = ready else {
            // A broken joint outlives a missing endpoint (a starved or removed body): the
            // break is remembered, so the joint is not re-created intact when the body comes
            // back. Only an edit of the component repairs it.
            if let Some(current) = live.get_mut(&entity)
                && (current.broken || sim.broken(id).is_some())
            {
                current.broken = true;
                continue;
            }
            if live.remove(&entity).is_some() {
                sim.delete(id);
            }
            continue;
        };
        if let Some(current) = live.get_mut(&entity) {
            let unchanged = current.first == first
                && current.second == second
                && structure(&current.config) == structure(config);
            if unchanged {
                if sim.live(id) {
                    if current.config.motors() != config.motors() {
                        sim.apply_motors(id, current.config.motors(), config.motors())?;
                    }
                    if current.config.break_limits() != config.break_limits() {
                        sim.set_break(id, config.break_limits())?;
                    }
                    current.config = config.clone();
                    continue;
                }
                if current.broken || sim.broken(id).is_some() {
                    // Stays broken until the component is edited: structure or thresholds.
                    if current.config.break_limits() == config.break_limits() {
                        current.broken = true;
                        current.config = config.clone();
                        continue;
                    }
                    sim.delete(id);
                }
                // Otherwise a body was rebuilt and took its joint with it: re-create.
            } else {
                sim.delete(id);
            }
        }
        if sim.full() {
            live.remove(&entity);
            if starved.0.insert(entity) {
                *starved.1 += 1;
            }
            continue;
        }
        starved.0.remove(&entity);
        sim.create(id, first.to_bits(), second.to_bits(), config)?;
        live.insert(
            entity,
            Live {
                config: config.clone(),
                first,
                second,
                broken: false,
            },
        );
    }
    Ok(())
}
pub(super) fn check_scene<C: Config>(
    world: &World,
    has_body: impl Fn(&World, Entity) -> bool,
) -> Result<()> {
    for entity_ref in crate::walk::with::<C>(world) {
        let Some(config) = entity_ref.get::<C>() else {
            continue;
        };
        config.check()?;
        let (a, b) = config.ends();
        let own = entity_ref.id();
        let named = [
            endpoint(world, own, a),
            b.as_deref()
                .and_then(|id| crate::services::find_entity(world, id)),
        ];
        if let (Some(first), Some(second)) = (named[0], named[1])
            && first == second
        {
            return Err(bad("must connect two different bodies"));
        }
        for body in named.into_iter().flatten() {
            // A fractured body lost its engine.PhysicsBody on purpose: the joint is simply
            // inactive (the sync removes it) and the scene stays valid.
            if !has_body(world, body) && world.get::<Fractured>(body).is_none() {
                return Err(bad(&format!(
                    "body entity has no engine.PhysicsBody{}D of the joint's dimension",
                    if C::DIMENSION == Dimension::Two { 2 } else { 3 }
                )));
            }
        }
    }
    Ok(())
}
