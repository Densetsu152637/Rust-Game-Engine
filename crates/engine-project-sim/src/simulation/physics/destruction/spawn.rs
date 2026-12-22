//! Fracturing one entity: the intact body goes and one body per fragment is spawned.
use super::geometry::{combine, compute};
use super::{
    Cached, Debris, DebrisFragment, Destructible3D, DestructionState, Event, Fractured,
    FragmentRender, MIN_FRAGMENT_VOLUME, Parts, Trigger,
};
use crate::runtime::{AuthoredId, EntityLookup, OwnedBy};
use crate::simulation::invalid;
use crate::simulation::physics::{BodyMaterial, Motion, PhysicsBody3D, Shape};
use crate::{Result, Transform};
use bevy_ecs::prelude::*;
use engine_destruction::Fracture;
use glam::{Quat, Vec3};
use serde_json::json;
use std::sync::Arc;

/// Fractures `entity` now: removes its body, spawns the fragments and queues the event.
pub(super) fn execute(
    parts: Parts<'_>,
    world: &mut World,
    state: &mut DestructionState,
    entity: Entity,
    trigger: &Trigger,
    events: &mut Vec<Event>,
) -> Result<Vec<Entity>> {
    let Parts {
        worlds,
        bodies,
        settings,
    } = parts;
    let config = world
        .get::<Destructible3D>(entity)
        .cloned()
        .ok_or_else(|| invalid("Entity has no engine.Destructible3D"))?;
    if world.get::<Fractured>(entity).is_some() {
        return Err(invalid("Entity has already fractured"));
    }
    config.check()?;
    let record = bodies
        .three
        .get(&entity)
        .ok_or_else(|| invalid("Entity has no synced physics body"))?;
    let id = entity.to_bits();
    let missing = || invalid("Entity has no synced physics body");
    let pose = worlds.three.pose(id).ok_or_else(missing)?;
    let velocity = worlds.three.velocity(id).ok_or_else(missing)?;
    let scale = record.pose.0;
    let position = Vec3::from(pose.position);
    let rotation = Quat::from_array(pose.rotation);
    let impact_local = trigger.point.map(|p| rotation.inverse() * (p - position));

    let fracture: Arc<Fracture> = if config.prefracture {
        let cached = state
            .cache()
            .get(&entity)
            .filter(|c| c.config == config && c.body == record.config && c.scale == scale)
            .map(|c| c.fracture.clone());
        match cached {
            Some(fracture) => fracture,
            None => {
                let fracture = Arc::new(compute(&config, &record.config, scale, None)?);
                state.cache().insert(
                    entity,
                    Cached {
                        config: config.clone(),
                        body: record.config.clone(),
                        scale,
                        fracture: fracture.clone(),
                    },
                );
                fracture
            }
        }
    } else {
        Arc::new(compute(&config, &record.config, scale, impact_local)?)
    };
    if fracture
        .fragments
        .iter()
        .any(|f| f.hull_volume < MIN_FRAGMENT_VOLUME)
    {
        return Err(invalid(
            "engine.Destructible3D fragments below 1e-9 m^3 cannot be physics bodies; use fewer fragments or a larger body",
        ));
    }
    let total_volume: f32 = fracture.fragments.iter().map(|f| f.volume).sum();
    let centre_local: Vec3 = fracture
        .fragments
        .iter()
        .map(|f| f.centroid * f.volume)
        .sum::<Vec3>()
        / total_volume;
    let base = settings.material(&record.config.material)?;
    let body_mass = worlds.three.mass(id).unwrap_or(0.);
    let target_mass = match (config.debris.density, body_mass > 0.) {
        (Some(density), _) => density * total_volume,
        (None, true) => body_mass,
        (None, false) => base.density * total_volume,
    };
    let (v, w) = (Vec3::from(velocity.linear), Vec3::from(velocity.angular));
    let inherit = config.debris.inherit_velocity;
    let offsets: Vec<Vec3> = fracture
        .fragments
        .iter()
        .map(|f| rotation * (f.centroid - centre_local))
        .collect();
    let masses: Vec<f32> = fracture
        .fragments
        .iter()
        .map(|f| target_mass * f.volume / total_volume)
        .collect();
    let mut scatter: Vec<Vec3> = offsets
        .iter()
        .map(|o| {
            let dir = if o.length() > 1e-6 {
                o.normalize()
            } else {
                Vec3::Y
            };
            dir * config.debris.scatter_speed
        })
        .collect();
    let mean = scatter
        .iter()
        .zip(&masses)
        .map(|(s, m)| *s * *m)
        .sum::<Vec3>()
        / target_mass;
    for s in &mut scatter {
        *s -= mean;
    }
    // Everything that can fail is checked before the first entity spawns: an error part-way
    // through would leave fragments next to the intact body.
    let densities: Vec<f32> = fracture
        .fragments
        .iter()
        .zip(&masses)
        .map(|(fragment, mass)| mass / fragment.hull_volume)
        .collect();
    if densities
        .iter()
        .any(|density| !(0.000001..=10_000.).contains(density))
    {
        return Err(invalid(
            "engine.Destructible3D fragment density is outside 0.000001..=10000 kg/m^3",
        ));
    }
    let owner_id = world
        .get::<AuthoredId>(entity)
        .map(|a| a.id.clone())
        .unwrap_or_else(|| format!("entity{}", entity.index()));
    state.sequence += 1;
    let sequence_base = state.sequence;
    let mut spawned = Vec::with_capacity(fracture.fragments.len());
    for (index, fragment) in fracture.fragments.iter().enumerate() {
        let local = fragment.local_hull_points();
        let density = densities[index];
        let material = BodyMaterial {
            density,
            friction: base.friction,
            restitution: base.restitution,
            friction_combine: combine(base.friction_combine),
            restitution_combine: combine(base.restitution_combine),
            sensor: base.sensor,
            layer: base.layer,
            mask: base.mask,
            preset: None,
            layer_name: None,
        };
        let linear = (v + w.cross(offsets[index])) * inherit + scatter[index];
        let frag_id = unique_id(world, &owner_id, index);
        let transform = Transform {
            position: (position + rotation * fragment.centroid).to_array(),
            rotation: rotation.to_array(),
            ..Transform::default()
        };
        let body = PhysicsBody3D {
            motion: Motion::Dynamic,
            shape: Shape::ConvexHull,
            points: local.iter().map(|p| p.to_array()).collect(),
            velocity: linear.to_array(),
            angular_velocity: (w * inherit).to_array(),
            ccd: record.config.ccd,
            material,
            ..PhysicsBody3D::default()
        };
        let fragment_entity = world
            .spawn((
                OwnedBy(entity),
                AuthoredId {
                    id: frag_id.clone(),
                    name: frag_id.clone(),
                },
                transform,
                body,
                DebrisFragment {
                    owner: entity,
                    index: index as u32,
                },
            ))
            .id();
        if let Some(mut lookup) = world.get_resource_mut::<EntityLookup>() {
            lookup.0.insert(frag_id.clone(), fragment_entity);
        }
        state.meshes.insert(
            fragment_entity,
            Arc::new(FragmentRender {
                positions: fragment
                    .mesh
                    .positions
                    .iter()
                    .map(|p| *p - fragment.centroid)
                    .collect(),
                triangles: fragment.mesh.triangles.clone(),
                interior: fragment.mesh.interior.clone(),
            }),
        );
        state.debris.insert(
            fragment_entity,
            Debris {
                owner: entity,
                index: index as u32,
                id: frag_id,
                pool: config.debris.pool.clone(),
                max_active: config.debris.max_active,
                recycle: config.debris.recycle,
                sequence: sequence_base + index as u64,
                volume: fragment.volume,
                age: 0.,
                lifetime: config.debris.lifetime,
                sleep_velocity: config.debris.sleep_velocity,
                slow_for: 0.,
            },
        );
        spawned.push(fragment_entity);
    }
    state.sequence = sequence_base + spawned.len() as u64;
    let point = trigger.point.unwrap_or(position);
    world
        .entity_mut(entity)
        .remove::<PhysicsBody3D>()
        .insert(Fractured {
            fragments: spawned.len() as u32,
            impulse: trigger.impulse,
            point,
        });
    state.cache().remove(&entity);
    state.pending.remove(&entity);
    state.refused.remove(&entity);
    state.damage.remove(&entity);
    events.push(Event {
        name: "fractured",
        target: entity,
        payload: json!({
            "dimension": 3,
            "cause": trigger.cause,
            "impulse": trigger.impulse,
            "force": trigger.force,
            "fragments": spawned.len(),
            "point": point.to_array(),
            "mass": body_mass,
            "linear_velocity": velocity.linear,
            "angular_velocity": velocity.angular,
        }),
    });
    state.enforce_pool(world, &config.debris.pool, events);
    // A pool smaller than the new fracture can recycle fragments of this very fracture.
    spawned.retain(|e| world.get_entity(*e).is_ok());
    Ok(spawned)
}
fn unique_id(world: &World, owner: &str, index: usize) -> String {
    let mut id = format!("{owner}#f{index}");
    let mut suffix = 1;
    while crate::services::find_entity(world, &id).is_some() {
        id = format!("{owner}#f{index}.{suffix}");
        suffix += 1;
    }
    id
}
