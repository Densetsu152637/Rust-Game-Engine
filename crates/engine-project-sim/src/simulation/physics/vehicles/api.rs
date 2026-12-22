//! Native vehicle API: driver controls, gear changes and state read back after a physics step.
use super::super::super::{invalid, mapped};
use super::super::{service, service_mut};
use super::Vehicle3D;
use crate::Result;
use bevy_ecs::prelude::*;
use engine_physics::dim3;
use glam::{Quat, Vec3};

/// One wheel after the last physics step, from [`vehicle_wheels`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelReadout {
    pub in_contact: bool,
    pub suspension_length: f32,
    pub suspension_velocity: f32,
    /// Spring plus damper force, which is also the tyre normal load (N).
    pub suspension_force: f32,
    pub slip_ratio: f32,
    pub slip_angle: f32,
    pub longitudinal_force: f32,
    pub lateral_force: f32,
    /// Rotation speed about the axle in rad/s (positive rolls forward).
    pub angular_velocity: f32,
    pub spin: f32,
    pub steer_angle: f32,
    pub contact_point: Vec3,
    pub contact_normal: Vec3,
    /// The physics body entity under the wheel.
    pub ground_entity: Option<Entity>,
    pub ground_friction: f32,
    /// Wheel centre and orientation in world space.
    pub position: Vec3,
    pub rotation: Quat,
    /// Wheel centre and orientation relative to the chassis (steer and spin included).
    pub local_position: Vec3,
    pub local_rotation: Quat,
}
impl From<&dim3::WheelState> for WheelReadout {
    fn from(s: &dim3::WheelState) -> Self {
        Self {
            in_contact: s.in_contact,
            suspension_length: s.suspension_length,
            suspension_velocity: s.suspension_velocity,
            suspension_force: s.suspension_force,
            slip_ratio: s.slip_ratio,
            slip_angle: s.slip_angle,
            longitudinal_force: s.longitudinal_force,
            lateral_force: s.lateral_force,
            angular_velocity: s.angular_velocity,
            spin: s.spin,
            steer_angle: s.steer_angle,
            contact_point: Vec3::from(s.contact_point),
            contact_normal: Vec3::from(s.contact_normal),
            ground_entity: s.ground_body.and_then(Entity::try_from_bits),
            ground_friction: s.ground_friction,
            position: Vec3::from(s.position),
            rotation: Quat::from_array(s.rotation),
            local_position: Vec3::from(s.local_position),
            local_rotation: Quat::from_array(s.local_rotation),
        }
    }
}
/// Vehicle state after the last physics step, from [`vehicle_state`].
#[derive(Clone, Debug, PartialEq)]
pub struct VehicleReadout {
    /// Speed along the vehicle forward direction in m/s (negative when reversing).
    pub speed: f32,
    pub lateral_speed: f32,
    pub engine_rpm: f32,
    pub engine_torque: f32,
    /// `-1` reverse, `0` neutral, `1..` forward.
    pub gear: i32,
    pub shifting: bool,
    pub steer_angle: f32,
    pub wheels_in_contact: usize,
    pub airborne: bool,
    pub wheels: Vec<WheelReadout>,
}

fn missing() -> crate::Error {
    invalid("Entity has no synced engine.Vehicle3D")
}
/// Sets the direct controls (`throttle`, `brake`, `handbrake` in 0..1, `steer` in -1..1) of
/// the entity's vehicle; they apply at the next physics sync.
pub fn set_vehicle_controls(
    world: &mut World,
    entity: Entity,
    throttle: f32,
    brake: f32,
    steer: f32,
    handbrake: f32,
) -> Result<()> {
    dim3::VehicleControls {
        throttle,
        brake,
        steer,
        handbrake,
    }
    .validate()
    .map_err(mapped)?;
    let mut vehicle = world
        .get_mut::<Vehicle3D>(entity)
        .ok_or_else(|| invalid("Entity has no engine.Vehicle3D"))?;
    vehicle.throttle = throttle;
    vehicle.brake = brake;
    vehicle.steer = steer;
    vehicle.handbrake = handbrake;
    Ok(())
}
/// Requests one gear up on the next sync (manual gearbox).
pub fn vehicle_shift_up(world: &mut World, entity: Entity) -> Result<()> {
    world
        .get_mut::<Vehicle3D>(entity)
        .ok_or_else(|| invalid("Entity has no engine.Vehicle3D"))?
        .shift_up += 1;
    Ok(())
}
/// Requests one gear down on the next sync (manual gearbox).
pub fn vehicle_shift_down(world: &mut World, entity: Entity) -> Result<()> {
    world
        .get_mut::<Vehicle3D>(entity)
        .ok_or_else(|| invalid("Entity has no engine.Vehicle3D"))?
        .shift_down += 1;
    Ok(())
}
/// Selects `gear` (`-1` reverse, `0` neutral, `1..`) on the next physics step. The vehicle
/// must be synced.
pub fn vehicle_set_gear(world: &mut World, entity: Entity, gear: i32) -> Result<()> {
    service_mut(world)?
        .worlds
        .three
        .set_vehicle_gear(entity.to_bits(), gear)
        .map_err(mapped)
}
/// Per-wheel state after the last physics step, in wheel order.
pub fn vehicle_wheels(world: &World, entity: Entity) -> Result<Vec<WheelReadout>> {
    let states = service(world)?
        .worlds
        .three
        .vehicle_wheel_states(entity.to_bits())
        .ok_or_else(missing)?;
    Ok(states.iter().map(Into::into).collect())
}
/// World pose of wheel `index` for a visual, if the vehicle has such a wheel.
pub fn vehicle_wheel_pose(world: &World, entity: Entity, index: usize) -> Result<(Vec3, Quat)> {
    let wheel = vehicle_wheels(world, entity)?
        .get(index)
        .copied()
        .ok_or_else(|| invalid("Vehicle has no such wheel"))?;
    Ok((wheel.position, wheel.rotation))
}
/// Vehicle and wheel state after the last physics step.
pub fn vehicle_state(world: &World, entity: Entity) -> Result<VehicleReadout> {
    let physics = service(world)?;
    let id = entity.to_bits();
    let state = physics.worlds.three.vehicle_state(id).ok_or_else(missing)?;
    Ok(VehicleReadout {
        speed: state.speed,
        lateral_speed: state.lateral_speed,
        engine_rpm: state.engine_rpm,
        engine_torque: state.engine_torque,
        gear: state.gear,
        shifting: state.shifting,
        steer_angle: state.steer_angle,
        wheels_in_contact: state.wheels_in_contact,
        airborne: state.airborne,
        wheels: vehicle_wheels(world, entity)?,
    })
}
