//! Buoyancy: sample points, drag and the impulses applied to dynamic bodies.
use super::super::component::{BuoyancyComponent, WaterBodyComponent};
use super::query::water_at_filtered;
use super::{BuoyancyStatus, MAX_BUOYANT_BODIES, Waters, authored_id};
use crate::Result;
use crate::simulation::physics::{self, Motion, PhysicsBody3D, Shape};
use bevy_ecs::prelude::*;
use engine_water::{
    BodyMotion, BuoyancyImpulse, BuoyancyPoint, DragParams, GRAVITY, WaterAt, box_points,
    buoyancy_impulse,
};
use glam::{Quat, Vec3};
use std::collections::BTreeMap;

/// Local sample points, total volume and slab height from the authored component and the
/// collider shape.
fn sample_layout(
    component: &BuoyancyComponent,
    body: &PhysicsBody3D,
) -> std::result::Result<(Vec<Vec3>, f32, f32), String> {
    let pi = std::f32::consts::PI;
    let bounds = match body.shape {
        Shape::Box => Some((
            Vec3::from(body.half_extents),
            8.0 * body.half_extents.iter().product::<f32>(),
        )),
        Shape::Ball => Some((
            Vec3::splat(body.radius),
            4.0 / 3.0 * pi * body.radius.powi(3),
        )),
        Shape::Capsule => Some((
            Vec3::new(body.radius, body.half_height + body.radius, body.radius),
            pi * body.radius.powi(2) * 2.0 * body.half_height
                + 4.0 / 3.0 * pi * body.radius.powi(3),
        )),
        Shape::Cylinder => Some((
            Vec3::new(body.radius, body.half_height, body.radius),
            pi * body.radius.powi(2) * 2.0 * body.half_height,
        )),
        _ => None,
    };
    let volume = if component.volume > 0.0 {
        component.volume
    } else {
        bounds
            .map(|(_, v)| v)
            .ok_or("volume 0 needs a box, ball, capsule or cylinder collider")?
    };
    if component.points.is_empty() {
        let (half, _) =
            bounds.ok_or("empty points need a box, ball, capsule or cylinder collider")?;
        let (points, height) = box_points(half, [2, 2, 2]);
        let height = if component.point_height > 0.0 {
            component.point_height
        } else {
            height
        };
        return Ok((points, volume, height));
    }
    let height = if component.point_height > 0.0 {
        component.point_height
    } else {
        bounds.map_or(0.5, |(half, _)| half.y)
    };
    Ok((
        component.points.iter().map(|p| Vec3::from(*p)).collect(),
        volume,
        height,
    ))
}

/// One floating body's sample count and the impulse of this tick.
struct Floated {
    /// World position of the physics body, kept for the next tick's mean velocity.
    position: Vec3,
    points: usize,
    impulse: BuoyancyImpulse,
}

pub(super) fn apply_buoyancy(world: &mut World, dt: f32) -> Result<()> {
    let mut bodies: Vec<(String, Entity)> = crate::walk::with::<BuoyancyComponent>(world)
        .filter(|e| e.contains::<BuoyancyComponent>())
        .map(|e| (authored_id(world, e.id()), e.id()))
        .collect();
    bodies.sort();
    bodies.truncate(MAX_BUOYANT_BODIES);
    let mut statuses = BTreeMap::new();
    let mut impulses = Vec::new();
    let mut positions = BTreeMap::new();
    {
        let world_ref: &World = world;
        let previous = &world_ref.resource::<Waters>().previous;
        let gravity = physics::physics_worlds(world_ref)
            .map(|(_, three)| Vec3::from(three.gravity()))
            .unwrap_or(Vec3::new(0.0, -GRAVITY, 0.0));
        for (_, entity) in bodies {
            let mut status = BuoyancyStatus::default();
            match float_body(world_ref, entity, previous.get(&entity), gravity, dt) {
                Ok(Floated {
                    position,
                    points,
                    impulse,
                }) => {
                    positions.insert(entity, position);
                    status.points = points;
                    status.submerged_fraction = impulse.submerged_fraction;
                    status.submerged_volume = impulse.submerged_volume;
                    status.buoyant_force = impulse.buoyant_force;
                    if impulse.submerged_volume > 0.0 {
                        impulses.push((entity, impulse));
                    }
                }
                Err(note) => status.notes.push(note),
            }
            statuses.insert(entity, status);
        }
    }
    for (entity, impulse) in impulses {
        // A body whose impulse cannot be applied (for example removed this tick) is noted,
        // not a reason to fail the tick.
        let mut applied = Ok(());
        if impulse.linear.is_finite() && impulse.linear != Vec3::ZERO {
            applied = physics::apply_impulse(world, entity, impulse.linear);
        }
        if applied.is_ok() && impulse.angular.is_finite() && impulse.angular != Vec3::ZERO {
            applied = physics::apply_angular_impulse(world, entity, impulse.angular);
        }
        if let (Err(error), Some(status)) = (applied, statuses.get_mut(&entity)) {
            status.notes.push(format!("buoyancy impulse: {error}"));
        }
    }
    let mut waters = world.resource_mut::<Waters>();
    waters.buoyancy = statuses;
    waters.previous = positions;
    Ok(())
}

/// The buoyancy impulse of one body, or the note saying why it does not float. `previous` is its
/// position at the previous tick's buoyancy pass (before that tick's physics step).
#[allow(clippy::expect_used)] // Invariant: callers pass entities listed with `engine.Buoyancy`.
fn float_body(
    world: &World,
    entity: Entity,
    previous: Option<&Vec3>,
    gravity: Vec3,
    dt: f32,
) -> std::result::Result<Floated, String> {
    let component = world
        .get::<BuoyancyComponent>(entity)
        .cloned()
        .expect("filtered");
    let Some(collider) = world.get::<PhysicsBody3D>(entity) else {
        return Err("engine.Buoyancy needs an engine.PhysicsBody3D".into());
    };
    if collider.motion != Motion::Dynamic {
        return Err("only dynamic bodies float".into());
    }
    let (local, volume, height) = sample_layout(&component, collider)?;
    let Ok(state) = physics::body_state(world, entity) else {
        return Err("the physics body is not synced yet".into());
    };
    let mass = physics::physics_worlds(world)
        .ok()
        .and_then(|(_, three)| three.mass(physics::body_id(entity)))
        .unwrap_or(0.0);
    let rotation: Quat = state.rotation;
    let share = volume / local.len() as f32;
    let points: Vec<BuoyancyPoint> = local
        .iter()
        .map(|p| BuoyancyPoint {
            position: state.position + rotation * *p,
            volume: share,
            height,
        })
        .collect();
    // The physics step integrates gravity after these impulses, so the velocity read
    // here is biased by the last substeps' gravity; the mean velocity over the last tick
    // (from the position change) is not. Teleports fall back to the reported value.
    let linear_velocity = previous
        .map(|p| (state.position - *p) / dt.max(1.0e-6))
        .filter(|v| v.distance(state.linear_velocity) <= 0.5 + 4.0 * gravity.length() * dt)
        .unwrap_or(state.linear_velocity);
    let motion = BodyMotion {
        center: state.position,
        linear_velocity,
        angular_velocity: state.angular_velocity,
        mass,
    };
    let params = DragParams {
        linear_drag: component.linear_drag,
        angular_drag: component.angular_drag,
        flow_drag: component.flow_drag,
        gravity,
    };
    let only = (!component.water.is_empty()).then_some(component.water.as_str());
    let impulse = buoyancy_impulse(&points, &motion, &params, dt, |p| {
        let q = water_at_filtered(world, p, only)?;
        let density = world
            .get::<WaterBodyComponent>(q.entity)
            .map_or(1.0, |w| w.density);
        Some(WaterAt {
            surface: q.surface_height,
            velocity: q.velocity,
            density,
        })
    });
    Ok(Floated {
        position: state.position,
        points: points.len(),
        impulse,
    })
}
