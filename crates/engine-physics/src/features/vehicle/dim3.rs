//! Raycast vehicles (docs/physics-vehicles.md). Three-dimensional worlds only.
//!
//! A vehicle is an existing dynamic body (the chassis) plus 2..=16 wheels. There are no wheel
//! bodies or colliders: every wheel probes the world with a ray (or a sphere cast) from its
//! mount point and the resulting spring, damper and tyre forces are applied to the chassis as
//! impulses in the extension `pre_step` hook, before Rapier integrates the step. Scene queries
//! use the broad phase built by the previous `step`, so colliders inserted since then are
//! invisible until the next step (step the world once after building a scene).
//!
//! The tyre ([`TyreDesc`]) and drivetrain ([`EngineDesc`], [`GearboxDesc`],
//! [`DifferentialDesc`]) models are in `tyre.rs` and `drivetrain.rs`; the descriptors,
//! controls and read-back states are in `desc.rs`; the suspension, wheel dynamics and
//! per-step orchestration are in `step.rs`. This file owns the per-world vehicle table and
//! the `World` API.
use super::*;
use crate::{Error, Result};
use std::collections::BTreeMap;

#[path = "desc.rs"]
mod desc;
#[path = "drivetrain.rs"]
mod drivetrain;
#[path = "step.rs"]
mod step;
#[path = "tyre.rs"]
mod tyre;
pub use desc::{
    AntiRollBar, SteeringDesc, SuspensionCast, VehicleControls, VehicleDesc, VehicleEvent,
    VehicleEventKind, VehicleState, WheelDesc, WheelState,
};
pub use drivetrain::{
    DifferentialDesc, EngineDesc, GearboxDesc, GearboxMode, MAX_GEARS, MAX_TORQUE_SAMPLES,
    RAD_S_TO_RPM, split_torque,
};
use step::{refresh_poses, step_vehicle};
pub use tyre::{PacejkaAxis, TyreDesc, TyreForces};

/// Most undrained vehicle events kept; later events are dropped (and counted).
pub const MAX_VEHICLE_EVENTS: usize = 65_536;
/// Most wheels per vehicle.
pub const MAX_WHEELS: usize = 16;
/// Most anti-roll bars per vehicle.
pub const MAX_ANTI_ROLL_BARS: usize = 8;
/// Wheel speed limit (rad/s) that keeps a runaway wheel finite.
const MAX_WHEEL_SPEED: f32 = 3000.;
/// Seconds without any wheel contact before a vehicle counts as airborne.
const AIRBORNE_DELAY: f32 = 0.1;
/// Minimum seconds between automatic shifts.
const SHIFT_COOLDOWN: f32 = 0.5;
/// Speed in m/s over which rolling resistance builds up to its full value.
const ROLLING_SPEED: f32 = 0.05;
/// Pedal level above which the automatic gearbox reads a pedal as pressed.
const PEDAL: f32 = 0.05;

struct Wheel {
    omega: f32,
    spin: f32,
    state: WheelState,
}
struct Vehicle {
    desc: VehicleDesc,
    controls: VehicleControls,
    wheels: Vec<Wheel>,
    gear: i32,
    shift_timer: f32,
    cooldown: f32,
    engine_rpm: f32,
    steer_angle: f32,
    state: VehicleState,
    airborne_time: f32,
    airborne: bool,
    shift_up: bool,
    shift_down: bool,
    requested_gear: Option<i32>,
    roll_start: bool,
}
#[derive(Default)]
struct Vehicles {
    map: BTreeMap<u64, Vehicle>,
    events: Vec<VehicleEvent>,
    dropped: u64,
}
impl Vehicles {
    fn push(events: &mut Vec<VehicleEvent>, dropped: &mut u64, id: u64, kind: VehicleEventKind) {
        if events.len() < MAX_VEHICLE_EVENTS {
            events.push(VehicleEvent { id, kind });
        } else {
            *dropped += 1;
        }
    }
}
impl Extension for Vehicles {
    fn order(&self) -> u16 {
        30
    }
    fn pre_step(&mut self, core: &mut Core, dt: f32) -> Result<()> {
        let ids: Vec<u64> = self.map.keys().copied().collect();
        for id in ids {
            let Some(vehicle) = self.map.get_mut(&id) else {
                continue;
            };
            let mut out = Vec::new();
            step_vehicle(core, id, vehicle, dt, &mut out)?;
            for kind in out {
                Self::push(&mut self.events, &mut self.dropped, id, kind);
            }
        }
        Ok(())
    }
    fn post_step(&mut self, core: &mut Core, _dt: f32) -> Result<()> {
        for (&id, vehicle) in &mut self.map {
            refresh_poses(core, id, vehicle);
        }
        Ok(())
    }
    fn body_removed(&mut self, _core: &mut Core, id: u64) {
        self.map.remove(&id);
        for vehicle in self.map.values_mut() {
            for wheel in &mut vehicle.wheels {
                if wheel.state.ground_body == Some(id) {
                    wheel.state.ground_body = None;
                }
            }
        }
    }
}

fn blank_wheel_state(desc: &WheelDesc) -> WheelState {
    WheelState {
        in_contact: false,
        suspension_length: desc.rest_length,
        suspension_velocity: 0.,
        suspension_force: 0.,
        slip_ratio: 0.,
        slip_angle: 0.,
        longitudinal_force: 0.,
        lateral_force: 0.,
        angular_velocity: 0.,
        spin: 0.,
        steer_angle: 0.,
        drive_torque: 0.,
        contact_point: [0.; 3],
        contact_normal: [0., 1., 0.],
        ground_body: None,
        ground_friction: 0.,
        position: [0.; 3],
        rotation: [0., 0., 0., 1.],
        local_rotation: [0., 0., 0., 1.],
        local_position: desc.mount,
    }
}
fn new_vehicle(desc: VehicleDesc) -> Vehicle {
    let wheels = desc
        .wheels
        .iter()
        .map(|w| Wheel {
            omega: 0.,
            spin: 0.,
            state: blank_wheel_state(w),
        })
        .collect();
    let idle = desc.engine.idle_rpm;
    Vehicle {
        desc,
        controls: VehicleControls::default(),
        wheels,
        gear: 0,
        shift_timer: 0.,
        cooldown: 0.,
        engine_rpm: idle,
        steer_angle: 0.,
        state: VehicleState {
            speed: 0.,
            lateral_speed: 0.,
            engine_rpm: idle,
            engine_torque: 0.,
            gear: 0,
            shifting: false,
            steer_angle: 0.,
            wheels_in_contact: 0,
            airborne: false,
        },
        airborne_time: 0.,
        airborne: false,
        shift_up: false,
        shift_down: false,
        requested_gear: None,
        roll_start: false,
    }
}

fn debug_vehicles(world: &World, sink: &mut DebugSink) {
    let Some(table) = world.extension::<Vehicles>() else {
        return;
    };
    for (&id, vehicle) in &table.map {
        let Ok(body) = world.core.body(id) else {
            continue;
        };
        let pose = *body.position();
        sink.anchor(id, "vehicle", body.translation().to_array());
        for (wd, wheel) in vehicle.desc.wheels.iter().zip(&vehicle.wheels) {
            let state = &wheel.state;
            let mount = pose.transform_point(vector(wd.mount));
            let ray_end = pose.rotation * vector(wd.suspension_dir) * (wd.rest_length + wd.radius);
            let colour = if state.in_contact {
                [0.2, 0.9, 0.3, 1.]
            } else {
                [0.9, 0.8, 0.2, 1.]
            };
            sink.line(mount.to_array(), (mount + ray_end).to_array(), colour);
            if state.in_contact {
                let point = vector(state.contact_point);
                let normal = vector(state.contact_normal);
                let up = -(pose.rotation * vector(wd.suspension_dir));
                // Contact normal, suspension force (blue) and tyre force (red).
                sink.line(
                    state.contact_point,
                    (point + normal * 0.4).to_array(),
                    [0.6, 0.6, 0.6, 1.],
                );
                sink.line(
                    state.contact_point,
                    (point + up * (state.suspension_force * 2e-4)).to_array(),
                    [0.2, 0.4, 1., 1.],
                );
                let [x, y, z, w] = state.local_rotation;
                let side = pose.rotation * (Rotation::from_xyzw(x, y, z, w) * vector(wd.axle));
                let heading = side.cross(up).normalize_or_zero();
                let tyre = heading * state.longitudinal_force + side * state.lateral_force;
                sink.line(
                    state.contact_point,
                    (point + tyre * 2e-4).to_array(),
                    [0.95, 0.25, 0.2, 1.],
                );
            }
        }
    }
}

impl World {
    /// Turns dynamic body `id` into a vehicle chassis. Mass, inertia and the chassis collider
    /// come from the body; the wheels are described by `desc`.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when [`VehicleDesc::validate`] fails, [`Error::NotFound`] for an
    /// unknown body, [`Error::WrongBodyKind`] when it is not dynamic and
    /// [`Error::AlreadyExists`] when it is already a vehicle.
    pub fn insert_vehicle(&mut self, id: u64, desc: VehicleDesc) -> Result<()> {
        let desc = desc.validate()?;
        if !self.core.body(id)?.is_dynamic() {
            return Err(Error::WrongBodyKind("vehicle requires a dynamic body"));
        }
        if self.is_vehicle(id) {
            return Err(Error::AlreadyExists("body is already a vehicle"));
        }
        self.add_debug_contributor("vehicle", debug_vehicles);
        // A vehicle is driven every step, so it must never be put to sleep: Rapier would
        // freeze it mid-step while the suspension still pushes on it.
        let activation = self.core.body_mut(id)?.activation_mut();
        activation.normalized_linear_threshold = -1.;
        activation.angular_threshold = -1.;
        activation.sleeping = false;
        let (_, table) = self.extension_mut::<Vehicles>();
        table.map.insert(id, new_vehicle(desc));
        Ok(())
    }
    /// Stops simulating `id` as a vehicle; the body stays a plain dynamic body.
    pub fn remove_vehicle(&mut self, id: u64) -> bool {
        let (core, table) = self.extension_mut::<Vehicles>();
        let removed = table.map.remove(&id).is_some();
        if removed && let Ok(body) = core.body_mut(id) {
            *body.activation_mut() = RigidBodyActivation::active();
            body.reset_forces(false);
            body.reset_torques(false);
        }
        removed
    }
    /// Whether body `id` is a vehicle.
    pub fn is_vehicle(&self, id: u64) -> bool {
        self.extension::<Vehicles>()
            .is_some_and(|t| t.map.contains_key(&id))
    }
    /// Settings of vehicle `id` (validated, directions normalized).
    pub fn vehicle_desc(&self, id: u64) -> Option<VehicleDesc> {
        Some(self.extension::<Vehicles>()?.map.get(&id)?.desc.clone())
    }
    /// Replaces the settings of a vehicle. Runtime state (wheel speeds, gear) is kept when
    /// the wheel count is unchanged and reset otherwise.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when [`VehicleDesc::validate`] fails and [`Error::NotFound`] when
    /// `id` is not a vehicle.
    pub fn set_vehicle_desc(&mut self, id: u64, desc: VehicleDesc) -> Result<()> {
        let desc = desc.validate()?;
        let vehicle = self.vehicle_mut(id)?;
        if vehicle.desc.wheels.len() == desc.wheels.len() {
            let top = desc.gearbox.top_gear();
            vehicle.gear = vehicle.gear.min(top);
            vehicle.desc = desc;
        } else {
            *vehicle = new_vehicle(desc);
        }
        Ok(())
    }
    fn vehicle_mut(&mut self, id: u64) -> Result<&mut Vehicle> {
        let (_, table) = self.extension_mut::<Vehicles>();
        table
            .map
            .get_mut(&id)
            .ok_or(Error::NotFound("unknown vehicle"))
    }
    /// Driver inputs, applied every step until changed.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when [`VehicleControls::validate`] fails and [`Error::NotFound`]
    /// when `id` is not a vehicle.
    pub fn set_vehicle_controls(&mut self, id: u64, controls: VehicleControls) -> Result<()> {
        let controls = controls.validate()?;
        self.vehicle_mut(id)?.controls = controls;
        Ok(())
    }
    /// Current driver inputs of vehicle `id`.
    pub fn vehicle_controls(&self, id: u64) -> Option<VehicleControls> {
        Some(self.extension::<Vehicles>()?.map.get(&id)?.controls)
    }
    /// Requests one gear up on the next step (manual gearbox only).
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when `id` is not a vehicle.
    pub fn vehicle_shift_up(&mut self, id: u64) -> Result<()> {
        self.vehicle_mut(id)?.shift_up = true;
        Ok(())
    }
    /// Requests one gear down on the next step (manual gearbox only).
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when `id` is not a vehicle.
    pub fn vehicle_shift_down(&mut self, id: u64) -> Result<()> {
        self.vehicle_mut(id)?.shift_down = true;
        Ok(())
    }
    /// Selects `gear` (`-1` reverse, `0` neutral, `1..` forward) on the next step in either
    /// gearbox mode.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when `id` is not a vehicle and [`Error::Invalid`] when the
    /// gearbox has no such gear.
    pub fn set_vehicle_gear(&mut self, id: u64, gear: i32) -> Result<()> {
        let vehicle = self.vehicle_mut(id)?;
        if !vehicle.desc.gearbox.valid_gear(gear) {
            return Err(Error::Invalid("gear out of range"));
        }
        vehicle.requested_gear = Some(gear);
        Ok(())
    }
    /// Sets every wheel to roll at the chassis speed on the next step (use after spawning a
    /// vehicle with a velocity so the tyres do not start locked).
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when `id` is not a vehicle.
    pub fn vehicle_roll_start(&mut self, id: u64) -> Result<()> {
        self.vehicle_mut(id)?.roll_start = true;
        Ok(())
    }
    /// Read-back of vehicle `id` after the last step.
    pub fn vehicle_state(&self, id: u64) -> Option<VehicleState> {
        Some(self.extension::<Vehicles>()?.map.get(&id)?.state)
    }
    /// Read-back of every wheel of vehicle `id`, in [`VehicleDesc::wheels`] order.
    pub fn vehicle_wheel_states(&self, id: u64) -> Option<Vec<WheelState>> {
        let vehicle = self.extension::<Vehicles>()?.map.get(&id)?;
        Some(vehicle.wheels.iter().map(|w| w.state).collect())
    }
    /// Read-back of wheel `wheel` of vehicle `id`.
    pub fn vehicle_wheel_state(&self, id: u64, wheel: usize) -> Option<WheelState> {
        let vehicle = self.extension::<Vehicles>()?.map.get(&id)?;
        vehicle.wheels.get(wheel).map(|w| w.state)
    }
    /// Vehicles in ascending id order.
    pub fn vehicle_ids(&self) -> Vec<u64> {
        self.extension::<Vehicles>()
            .map_or_else(Vec::new, |t| t.map.keys().copied().collect())
    }
    /// Takes the events collected since the last drain (at most [`MAX_VEHICLE_EVENTS`]).
    pub fn drain_vehicle_events(&mut self) -> Vec<VehicleEvent> {
        let (_, table) = self.extension_mut::<Vehicles>();
        std::mem::take(&mut table.events)
    }
    /// Events dropped because the buffer was full.
    pub fn dropped_vehicle_events(&self) -> u64 {
        self.extension::<Vehicles>().map_or(0, |t| t.dropped)
    }
}
