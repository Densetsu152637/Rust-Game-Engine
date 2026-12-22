//! Authored raycast vehicles (`engine.Vehicle3D`) driven by engine-physics' vehicle model.
//!
//! The component sits on an entity that also carries a **dynamic** `engine.PhysicsBody3D`
//! (the chassis; its collider, mass and inertia are the vehicle's). It lists the wheels
//! (suspension, brakes, steering, drive flags), the tyre, engine, gearbox and differential
//! settings and an input mapping. Every physics step the feature copies the effective
//! controls into engine-physics: the direct fields (`throttle`, `brake`, `steer`,
//! `handbrake`, written by scripts, behaviours or MCP) combined with the mapped gameplay
//! actions from the `ActionFrame` resource. Wheel poses are written to the optional per-wheel
//! `entity` references after the step. See `docs/physics-vehicles.md`.
use super::super::{invalid, mapped, world_pose, write_world_pose};
use super::{Context, Feature, Frame, Resolved, Worlds, emit};
use crate::{ActionFrame, Result};
use bevy_ecs::prelude::*;
use engine_physics::dim3;
use glam::{Quat, Vec3};
use serde_json::{Value, json};
use std::collections::BTreeMap;

mod api;

pub use api::{
    VehicleReadout, WheelReadout, set_vehicle_controls, vehicle_set_gear, vehicle_shift_down,
    vehicle_shift_up, vehicle_state, vehicle_wheel_pose, vehicle_wheels,
};
pub use engine_project_core::simulation::physics::vehicles::{
    AntiRollSettings, CastKind, CurveSettings, DifferentialKind, DifferentialSettings,
    EngineSettings, GearMode, GearboxSettings, InputMapping, SteeringSettings, TyreSettings,
    Vehicle3D, WheelSettings,
};

/// Analog value of `action`: its axis value when it has one, else 1 while held.
fn action_value(frame: Option<&ActionFrame>, action: &str) -> f32 {
    let Some(frame) = frame.filter(|_| !action.is_empty()) else {
        return 0.;
    };
    match frame.values.get(action) {
        Some(value) if value.is_finite() => *value,
        _ => f32::from(u8::from(frame.held(action))),
    }
}
/// Direct controls combined with the mapped actions.
fn effective_controls(
    config: &Vehicle3D,
    frame: Option<&ActionFrame>,
) -> Result<dim3::VehicleControls> {
    let direct = config.direct()?;
    let map = &config.input;
    let pedal = |name: &str, direct: f32| direct.max(action_value(frame, name).clamp(0., 1.));
    let steer = action_value(frame, &map.steer_right).clamp(0., 1.)
        - action_value(frame, &map.steer_left).clamp(0., 1.);
    Ok(dim3::VehicleControls {
        throttle: pedal(&map.throttle, direct.throttle),
        brake: pedal(&map.brake, direct.brake),
        handbrake: pedal(&map.handbrake, direct.handbrake),
        steer: (direct.steer + steer).clamp(-1., 1.),
    })
}

/// What the feature last pushed into engine-physics for one entity.
struct Link {
    desc: dim3::VehicleDesc,
    shift_up: u64,
    shift_down: u64,
}
pub(super) struct Vehicles {
    links: BTreeMap<Entity, Link>,
}
impl Vehicles {
    pub(super) fn new() -> Self {
        Self {
            links: BTreeMap::new(),
        }
    }
}

fn check_scene(world: &World) -> Result<()> {
    for entity in crate::walk::with::<Vehicle3D>(world) {
        let Some(config) = entity.get::<Vehicle3D>() else {
            continue;
        };
        config.desc()?;
        config.direct()?;
        let Some(body) = entity.get::<super::PhysicsBody3D>() else {
            // A fractured chassis lost its body on purpose: the vehicle is inactive.
            if entity.contains::<super::Fractured>() {
                continue;
            }
            return Err(invalid("A vehicle requires an engine.PhysicsBody3D"));
        };
        if body.motion != super::Motion::Dynamic {
            return Err(invalid("A vehicle requires a dynamic physics body"));
        }
        if entity.contains::<super::CharacterController3D>() {
            return Err(invalid(
                "A vehicle cannot share an entity with a character controller",
            ));
        }
        for wheel in &config.wheels {
            if let Some(id) = wheel.entity.as_deref().filter(|id| !id.is_empty()) {
                let target = crate::services::find_entity(world, id)
                    .ok_or_else(|| invalid(format!("Unknown wheel entity {id}")))?;
                if target == entity.id() {
                    return Err(invalid("A wheel entity must differ from the chassis"));
                }
            }
        }
    }
    Ok(())
}

fn sync_vehicles(
    worlds: &mut Worlds,
    bodies: &super::Bodies,
    links: &mut BTreeMap<Entity, Link>,
    world: &World,
) -> Result<()> {
    let physics = &mut worlds.three;
    let stale: Vec<Entity> = links
        .keys()
        .filter(|e| world.get::<Vehicle3D>(**e).is_none())
        .copied()
        .collect();
    for entity in stale {
        physics.remove_vehicle(entity.to_bits());
        links.remove(&entity);
    }
    let frame = world.get_resource::<ActionFrame>();
    for entity in crate::walk::with::<Vehicle3D>(world) {
        let e = entity.id();
        let Some(config) = entity.get::<Vehicle3D>() else {
            continue;
        };
        if !bodies.three.contains_key(&e) {
            // No body (starved, or fractured): the vehicle waits, or ends with its chassis.
            if links.remove(&e).is_some() {
                physics.remove_vehicle(e.to_bits());
            }
            continue;
        }
        let id = e.to_bits();
        let desc = config.desc()?;
        if !physics.is_vehicle(id) {
            physics.insert_vehicle(id, desc.clone()).map_err(mapped)?;
            if config.spawn_rolling {
                physics.vehicle_roll_start(id).map_err(mapped)?;
            }
            links.insert(
                e,
                Link {
                    desc,
                    shift_up: config.shift_up,
                    shift_down: config.shift_down,
                },
            );
        } else if let Some(link) = links.get_mut(&e)
            && link.desc != desc
        {
            physics.set_vehicle_desc(id, desc.clone()).map_err(mapped)?;
            link.desc = desc;
        }
        let controls = effective_controls(config, frame)?;
        physics.set_vehicle_controls(id, controls).map_err(mapped)?;
        let Some(link) = links.get_mut(&e) else {
            continue;
        };
        let pressed = |name: &str| frame.is_some_and(|f| !name.is_empty() && f.pressed(name));
        if config.shift_up != link.shift_up || pressed(&config.input.shift_up) {
            link.shift_up = config.shift_up;
            physics.vehicle_shift_up(id).map_err(mapped)?;
        }
        if config.shift_down != link.shift_down || pressed(&config.input.shift_down) {
            link.shift_down = config.shift_down;
            physics.vehicle_shift_down(id).map_err(mapped)?;
        }
    }
    Ok(())
}

fn authored(world: &World, entity: Option<u64>) -> Value {
    entity
        .and_then(Entity::try_from_bits)
        .and_then(|e| world.get::<crate::AuthoredId>(e))
        .map_or(Value::Null, |id| json!(id.id))
}

impl Feature for Vehicles {
    fn name(&self) -> &'static str {
        "vehicles"
    }
    fn register_components(&self, app: &mut engine_core::EngineApp) -> Result<()> {
        crate::register_component::<Vehicle3D>(app, "engine.Vehicle3D", 1)
    }
    fn validate(&self, world: &World, _settings: &Resolved) -> Result<()> {
        check_scene(world)
    }
    fn sync(&mut self, cx: Context<'_>, world: &World) -> Result<()> {
        sync_vehicles(cx.worlds, cx.bodies, &mut self.links, world)
    }
    fn after_substep(&mut self, cx: Context<'_>, world: &mut World, _dt: f32) -> Result<()> {
        for event in cx.worlds.three.drain_vehicle_events() {
            let Some(target) = Entity::try_from_bits(event.id) else {
                continue;
            };
            if world.get_entity(target).is_err() {
                continue;
            }
            let (name, payload) = match event.kind {
                dim3::VehicleEventKind::GearChanged { from, to } => {
                    ("gear_changed", json!({"from": from, "to": to, "gear": to}))
                }
                dim3::VehicleEventKind::WheelContact {
                    wheel,
                    started,
                    ground_body,
                } => (
                    "wheel_contact",
                    json!({
                        "wheel": wheel,
                        "phase": if started { "start" } else { "stop" },
                        "ground": authored(world, ground_body),
                    }),
                ),
                dim3::VehicleEventKind::Airborne => ("airborne", json!({})),
                dim3::VehicleEventKind::Landed { impact_speed } => {
                    ("landed", json!({"impact_speed": impact_speed}))
                }
                // Event kinds added to engine-physics later have no script event yet.
                _ => continue,
            };
            emit(world, self, name, target, None, payload)?;
        }
        Ok(())
    }
    fn after_frame(&mut self, cx: Context<'_>, world: &mut World, _frame: Frame) -> Result<()> {
        // Wheel visuals: chassis world pose composed with the simulated wheel-local pose, so
        // the result also holds when the chassis `Transform` is interpolated. Runs every
        // frame, so visuals that are not children of the chassis follow it on frames without
        // a physics step too.
        let mut writes = Vec::new();
        for &entity in self.links.keys() {
            let Some(config) = world.get::<Vehicle3D>(entity) else {
                continue;
            };
            let Some(states) = cx.worlds.three.vehicle_wheel_states(entity.to_bits()) else {
                continue;
            };
            let Ok((_, chassis_rotation, chassis_position)) = world_pose(world, entity) else {
                continue;
            };
            for (wheel, state) in config.wheels.iter().zip(&states) {
                let Some(visual) = wheel
                    .entity
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .and_then(|id| crate::services::find_entity(world, id))
                else {
                    continue;
                };
                let rotation = chassis_rotation * Quat::from_array(state.local_rotation);
                let position =
                    chassis_position + chassis_rotation * Vec3::from(state.local_position);
                writes.push((visual, rotation, position));
            }
        }
        // Parents before children, like dynamic write-back.
        writes.sort_by_key(|(e, ..)| super::bodies::depth(world, *e));
        for (visual, rotation, position) in writes {
            let (scale, ..) = world_pose(world, visual)?;
            write_world_pose(world, visual, scale, rotation, position)?;
        }
        Ok(())
    }
}
