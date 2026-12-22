//! The native destruction API.
use super::feature::deliver;
use super::geometry::compute;
use super::spawn::execute;
use super::{
    Destructible3D, DestructibleStatus, DestructionState, FractureReport, Fractured, FragmentInfo,
    FragmentRender, Parts, Trigger,
};
use crate::Result;
use crate::simulation::physics::PhysicsBody3D;
use crate::simulation::{Services, invalid};
use bevy_ecs::prelude::*;
use glam::Vec3;
use std::sync::Arc;

/// Fractures `entity` immediately, as if `impulse` (N*s) had hit it at world-space
/// `impact_point`. The body must be synced (it exists after the first simulation tick).
/// The intact body is removed on the next tick; fragments become bodies on the next tick too.
///
/// # Errors
/// Returns an error for a non-finite point or a negative or non-finite impulse, when
/// physics services are disabled, the entity has no `engine.Destructible3D` or synced body or has already
/// fractured, the fracture is refused or an event cannot be queued.
pub fn fracture_now(
    world: &mut World,
    entity: Entity,
    impact_point: Vec3,
    impulse: f32,
) -> Result<FractureReport> {
    if !impact_point.is_finite() || !impulse.is_finite() || impulse < 0. {
        return Err(invalid(
            "fracture_now needs a finite impact point and a non-negative impulse",
        ));
    }
    if !world.contains_resource::<Services>() {
        return Err(invalid("Physics services are disabled"));
    }
    if !world.contains_resource::<DestructionState>() {
        world.insert_resource(DestructionState::default());
    }
    let trigger = Trigger {
        point: Some(impact_point),
        impulse,
        force: 0.,
        cause: "api",
    };
    let (fragments, events) = world.resource_scope(|world, mut services: Mut<Services>| {
        world.resource_scope(|world, mut state: Mut<DestructionState>| {
            let physics = &mut services.physics;
            let parts = Parts {
                worlds: &mut physics.worlds,
                bodies: &physics.bodies,
                settings: &physics.settings,
            };
            let mut events = Vec::new();
            let fragments = execute(parts, world, &mut state, entity, &trigger, &mut events)?;
            Ok::<_, crate::Error>((fragments, events))
        })
    })?;
    deliver(world, events)?;
    Ok(FractureReport {
        fragments,
        impulse,
        point: impact_point,
    })
}
/// Live fragments of a fractured `entity`, ordered by index.
pub fn fragments(world: &World, entity: Entity) -> Vec<FragmentInfo> {
    let Some(state) = world.get_resource::<DestructionState>() else {
        return vec![];
    };
    let mut result: Vec<FragmentInfo> = state
        .debris
        .iter()
        .filter(|(_, d)| d.owner == entity)
        .map(|(e, d)| FragmentInfo {
            entity: *e,
            index: d.index,
            volume: d.volume,
            age: d.age,
        })
        .collect();
    result.sort_by_key(|f| f.index);
    result
}
/// Render mesh of a fragment entity, relative to the entity's origin. Present while the
/// fragment is alive. The renderer hookup draws these through a `PipelineFeature`; until then
/// the physics debug view draws the hulls.
pub fn fragment_mesh(world: &World, fragment: Entity) -> Option<Arc<FragmentRender>> {
    world
        .get_resource::<DestructionState>()?
        .meshes
        .get(&fragment)
        .cloned()
}
/// Fracture threshold and damage state of `entity`.
///
/// # Errors
/// Returns an error when the entity has no `engine.Destructible3D`.
pub fn destructible_status(world: &World, entity: Entity) -> Result<DestructibleStatus> {
    let config = world
        .get::<Destructible3D>(entity)
        .ok_or_else(|| invalid("Entity has no engine.Destructible3D"))?;
    let state = world.get_resource::<DestructionState>();
    Ok(DestructibleStatus {
        fractured: world.get::<Fractured>(entity).is_some(),
        damage: state
            .and_then(|s| s.damage.get(&entity).copied())
            .unwrap_or(0.),
        health: config.health,
        threshold: config.threshold,
        prefractured: state.is_some_and(|s| s.cache().contains_key(&entity)),
        live_fragments: state.map_or(0, |s| {
            s.debris.values().filter(|d| d.owner == entity).count()
        }),
        refused: state.and_then(|s| s.refused.get(&entity).map(|r| r.reason.clone())),
    })
}
/// Sets `engine.Destructible3D.threshold` (in the unit of its `threshold_mode`).
///
/// # Errors
/// Returns an error when the entity has no `engine.Destructible3D` or the value is invalid.
pub fn set_fracture_threshold(world: &mut World, entity: Entity, threshold: f32) -> Result<()> {
    let mut config = world
        .get_mut::<Destructible3D>(entity)
        .ok_or_else(|| invalid("Entity has no engine.Destructible3D"))?;
    let mut updated = config.clone();
    updated.threshold = threshold;
    updated.check()?;
    config.threshold = threshold;
    Ok(())
}
/// Live debris bodies, in one pool or all.
pub fn debris_count(world: &World, pool: Option<&str>) -> usize {
    let Some(state) = world.get_resource::<DestructionState>() else {
        return 0;
    };
    match pool {
        Some(pool) => state.debris_in(pool),
        None => state.debris.len(),
    }
}
/// What a fracture of `config` on `body` would produce, without touching the world.
/// `scale` is the body's world scale.
///
/// # Errors
/// Returns an error when `config` is invalid or the body cannot be fractured.
pub fn preview_fracture(
    config: &Destructible3D,
    body: &PhysicsBody3D,
    scale: Vec3,
) -> Result<Vec<f32>> {
    config.check()?;
    let fracture = compute(config, body, scale, None)?;
    Ok(fracture.fragments.iter().map(|f| f.volume).collect())
}
