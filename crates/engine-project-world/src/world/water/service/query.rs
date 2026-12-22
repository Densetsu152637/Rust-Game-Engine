//! The native query API: water at a point, surfaces, statuses and tick failures.
use super::{Body, BuoyancyStatus, Ground, WaterQuery, WaterStatus, Waters, local_ground};
use bevy_ecs::prelude::*;
use engine_water::{SurfaceSample, Underwater, WaterSurface};
use glam::{Vec2, Vec3};
use std::sync::Arc;

/// Why `entity` was skipped by the last tick (more than [`MAX_WATER_BODIES`](super::MAX_WATER_BODIES) water bodies, a
/// singular transform, an invalid wave setup), if it was. Skipped bodies do not fail the tick.
pub fn failure(world: &World, entity: Entity) -> Option<String> {
    world
        .get_resource::<Waters>()?
        .failures
        .get(&entity)
        .cloned()
}

fn query_body(ground: &Ground, entity: Entity, body: &Body, point: Vec3) -> Option<WaterQuery> {
    let local = body.local_from_world.transform_point3(point);
    let sampler = local_ground(ground, body);
    let sample: SurfaceSample = body.surface.sample(Vec2::new(local.x, local.z), &sampler)?;
    let surface =
        body.world_from_local
            .transform_point3(Vec3::new(local.x, sample.height, local.z));
    let depth = surface.y - point.y;
    let underwater = (depth > 0.0).then(|| Underwater {
        depth,
        fog_color: body.surface.optics.fog_color,
        fog_density: body.surface.optics.fog_density,
        transmittance: body.surface.optics.transmittance(depth),
    });
    Some(WaterQuery {
        entity,
        id: body.id.clone(),
        surface_height: surface.y,
        normal: body
            .world_from_local
            .transform_vector3(sample.normal)
            .normalize_or(Vec3::Y),
        velocity: body.world_from_local.transform_vector3(sample.velocity),
        depth,
        underwater,
        crest_foam: sample.crest_foam,
        shore_foam: sample.attenuation.foam,
        amplitude: sample.attenuation.amplitude,
        residual: sample.residual,
    })
}

/// The water at world `point`: among the bodies whose surface covers the point horizontally
/// (optionally only the one with authored id `only`), the one with the highest surface.
pub fn water_at_filtered(world: &World, point: Vec3, only: Option<&str>) -> Option<WaterQuery> {
    let waters = world.get_resource::<Waters>()?;
    let mut best: Option<WaterQuery> = None;
    for (entity, body) in &waters.bodies {
        if only.is_some_and(|id| id != body.id) {
            continue;
        }
        if let Some(q) = query_body(&waters.ground, *entity, body, point)
            && best
                .as_ref()
                .is_none_or(|b| q.surface_height > b.surface_height)
        {
            best = Some(q);
        }
    }
    best
}

/// The water at world `point` (highest covering surface), or `None` where there is none.
pub fn water_at(world: &World, point: Vec3) -> Option<WaterQuery> {
    water_at_filtered(world, point, None)
}

/// Underwater state of world `point`, with the water body's id.
pub fn underwater_at(world: &World, point: Vec3) -> Option<(String, Underwater)> {
    let q = water_at(world, point)?;
    Some((q.id, q.underwater?))
}

/// The current surface of a water entity (local frame), for custom queries.
pub fn surface(world: &World, entity: Entity) -> Option<Arc<WaterSurface>> {
    Some(
        world
            .get_resource::<Waters>()?
            .bodies
            .get(&entity)?
            .surface
            .clone(),
    )
}

/// Status of a water entity; `None` before its first tick.
pub fn status(world: &World, entity: Entity) -> Option<WaterStatus> {
    let waters = world.get_resource::<Waters>()?;
    let body = waters.bodies.get(&entity)?;
    Some(WaterStatus {
        kind: body.component.kind,
        model: body.component.waves.model,
        render_path: body.render_path,
        mesh_vertices: body.mesh_counts.0,
        mesh_triangles: body.mesh_counts.1,
        wave_time: body.wave_time,
        lipschitz: body.gerstner.as_ref().map(|g| g.lipschitz()),
        steepness_scale: body.gerstner.as_ref().map(|g| g.steepness_scale()),
        significant_height: body.spectrum.as_ref().map(|s| s.stats().significant_height),
        discharge: body.river.as_ref().map(|r| r.discharge()),
        river_length: body.river.as_ref().map(|r| r.length()),
        shoreline_ground: body.component.shoreline.use_terrain
            && !waters.ground.terrains.is_empty(),
        revision: body.revision,
        notes: body.notes.clone(),
    })
}

/// What buoyancy did to `entity` in the last tick.
pub fn buoyancy_status(world: &World, entity: Entity) -> Option<BuoyancyStatus> {
    world
        .get_resource::<Waters>()?
        .buoyancy
        .get(&entity)
        .cloned()
}
