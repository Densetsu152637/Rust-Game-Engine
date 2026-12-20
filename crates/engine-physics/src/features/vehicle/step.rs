//! One vehicle step: ground probes, suspension, drivetrain, tyres, wheel dynamics, chassis
//! forces and read-back states, in that order. Each pass is its own function; the order of
//! the force list is part of the deterministic result, so passes push in a fixed order.
use super::*;
use rapier::parry::math::AngularInertia;
use rapier::parry::query::ShapeCastOptions;
use rapier::parry::shape::Ball;
use rapier::pipeline::QueryFilter as RapierFilter;

/// Steer angle in radians (positive turns right) of a steerable wheel.
fn steer_rotation(up: Vector, angle: f32) -> Rotation {
    Rotation::from_axis_angle(up, -angle)
}

/// Wheel centre and orientation for the current chassis pose.
pub(super) fn refresh_poses(core: &Core, id: u64, vehicle: &mut Vehicle) {
    let Ok(body) = core.body(id) else {
        return;
    };
    let pose = *body.position();
    for (index, wheel) in vehicle.wheels.iter_mut().enumerate() {
        let desc = &vehicle.desc.wheels[index];
        let dir = vector(desc.suspension_dir);
        let local = vector(desc.mount) + dir * wheel.state.suspension_length;
        let steer = if desc.steer {
            steer_rotation(-dir, wheel.state.steer_angle)
        } else {
            Rotation::IDENTITY
        };
        let spin = Rotation::from_axis_angle(vector(desc.axle), wheel.spin);
        let relative = steer * spin;
        wheel.state.local_position = local.to_array();
        wheel.state.local_rotation = relative.to_array();
        wheel.state.position = pose.transform_point(local).to_array();
        wheel.state.rotation = (pose.rotation * relative).to_array();
    }
}

/// Where a wheel found the ground.
struct Probe {
    handle: ColliderHandle,
    /// Distance from the mount to the wheel centre (before clamping).
    length: f32,
    point: Vector,
    normal: Vector,
}

/// Chassis quantities read once at the start of a step.
struct Chassis {
    handle: RigidBodyHandle,
    groups: InteractionGroups,
    pose: Pose,
    com: Vector,
    lin: Vector,
    inv_mass: f32,
    inv_inertia: AngularInertia,
    up: Vector,
    side: Vector,
    /// Speed along the vehicle forward direction (m/s).
    speed: f32,
}
impl Chassis {
    /// Reads the chassis of vehicle `id`; `None` when the body is not dynamic.
    fn read(core: &Core, id: u64, desc: &VehicleDesc) -> Result<Option<Self>> {
        let entry = core.entry(id)?;
        let body = core.body(id)?;
        if !body.is_dynamic() {
            return Ok(None);
        }
        let pose = *body.position();
        let rot = pose.rotation;
        let lin = body.linvel();
        let mass = body.mass();
        let groups = core
            .rapier
            .colliders
            .get(entry.collider)
            .map_or_else(InteractionGroups::all, |c| c.collision_groups());
        let forward = rot * vector(desc.forward);
        let up = rot * desc.up();
        Ok(Some(Self {
            handle: entry.body,
            groups,
            pose,
            com: body.center_of_mass(),
            lin,
            inv_mass: if mass > 0. { mass.recip() } else { 0. },
            inv_inertia: body.mass_properties().local_mprops.world_inv_inertia(&rot),
            up,
            side: forward.cross(up),
            speed: lin.dot(forward),
        }))
    }
    /// Inverse effective mass of the chassis for an impulse along `normal` at `point`.
    fn inv_eff(&self, point: Vector, normal: Vector) -> f32 {
        let arm = (point - self.com).cross(normal);
        self.inv_mass + arm.dot(self.inv_inertia * arm)
    }
}

/// Read-only inputs shared by the passes of one step.
struct Pass<'a> {
    body: &'a RigidBody,
    chassis: &'a Chassis,
    desc: &'a VehicleDesc,
    dt: f32,
}

/// Forces collected by the passes, applied together at the end of the step.
#[derive(Default)]
struct Forces {
    /// Chassis impulses and their application points.
    impulses: Vec<(Vector, Vector)>,
    /// Reaction impulses on dynamic ground bodies.
    reactions: Vec<(RigidBodyHandle, Vector, Vector)>,
}

/// Per-wheel geometry and ground contact of one step.
struct Contact {
    mount: Vector,
    dir: Vector,
    up: Vector,
    axle: Vector,
    heading: Vector,
    probe: Option<Probe>,
    length: f32,
    compression: f32,
    friction: f32,
    ground_velocity: Vector,
    ground_id: Option<u64>,
    ground_body: Option<RigidBodyHandle>,
    load: f32,
}

/// Drivetrain output of one step.
struct Drive {
    /// Engine torque at the crank (N m).
    crank: f32,
    /// Drive torque per wheel (N m), zero for undriven wheels.
    torque: Vec<f32>,
    /// Indices of driven wheels.
    driven: Vec<usize>,
    /// The brake pedal after the automatic gearbox swapped pedals in reverse.
    brake_pedal: f32,
    locked: bool,
}

pub(super) fn step_vehicle(
    core: &mut Core,
    id: u64,
    v: &mut Vehicle,
    dt: f32,
    events: &mut Vec<VehicleEventKind>,
) -> Result<()> {
    let desc = v.desc.clone();
    let Some(chassis) = Chassis::read(core, id, &desc)? else {
        return Ok(());
    };
    update_steering(v, &desc.steering, chassis.speed, dt);
    if v.roll_start {
        v.roll_start = false;
        for (wheel, wd) in v.wheels.iter_mut().zip(&desc.wheels) {
            wheel.omega = chassis.speed / wd.radius;
        }
    }
    let mut contacts = probe_wheels(core, &chassis, &desc, v.steer_angle);
    let touching = contacts.iter().filter(|c| c.probe.is_some()).count();
    let mut forces = Forces::default();
    let body = core.body(id)?;
    let pass = Pass {
        body,
        chassis: &chassis,
        desc: &desc,
        dt,
    };
    apply_suspension(&pass, &mut v.wheels, &mut contacts, &mut forces);
    let drive = drivetrain(v, &desc, chassis.speed, dt, events);
    let net_torque = apply_tyres(
        &pass,
        &mut v.wheels,
        &contacts,
        &drive,
        touching,
        &mut forces,
    );
    integrate_wheels(v, &desc, &drive, &net_torque, dt);
    // Aerodynamics at the centre of mass.
    let velocity = chassis.lin;
    let airspeed = velocity.length();
    if airspeed > 1e-3 {
        let drag = -velocity * (desc.drag * airspeed);
        let down = -chassis.up * (desc.downforce * airspeed * airspeed);
        forces.impulses.push(((drag + down) * dt, chassis.com));
    }
    apply_forces(core, id, forces, dt)?;
    update_wheel_states(v, &desc, &contacts, &drive.torque, dt, events);
    update_airborne(v, touching, &chassis, dt, events);
    v.state = VehicleState {
        speed: chassis.speed,
        lateral_speed: chassis.lin.dot(chassis.side),
        engine_rpm: v.engine_rpm,
        engine_torque: drive.crank,
        gear: v.gear,
        shifting: v.shift_timer > 0.,
        steer_angle: v.steer_angle,
        wheels_in_contact: touching,
        airborne: v.airborne,
    };
    Ok(())
}

/// Speed-sensitive steering target, rate limited.
fn update_steering(v: &mut Vehicle, steering: &SteeringDesc, speed: f32, dt: f32) {
    let factor = if steering.reduction_speed > 0. {
        1. - (1. - steering.min_factor) * (speed.abs() / steering.reduction_speed).min(1.)
    } else {
        1.
    };
    let target = v.controls.steer * steering.max_angle * factor;
    let delta = (steering.rate * dt).max(0.);
    v.steer_angle += (target - v.steer_angle).clamp(-delta, delta);
}

fn probe(
    core: &Core,
    chassis: &Chassis,
    cast: SuspensionCast,
    desc: &WheelDesc,
    origin: Vector,
    dir: Vector,
) -> Option<Probe> {
    let filter = RapierFilter::new()
        .exclude_rigid_body(chassis.handle)
        .exclude_sensors()
        .groups(chassis.groups);
    let rapier = &core.rapier;
    let queries = rapier.broad_phase.as_query_pipeline(
        rapier.narrow_phase.query_dispatcher(),
        &rapier.bodies,
        &rapier.colliders,
        filter,
    );
    match cast {
        SuspensionCast::Ray => {
            let ray = Ray::new(origin, dir);
            let reach = desc.rest_length + desc.radius;
            let (handle, hit) = queries.cast_ray_and_get_normal(&ray, reach, true)?;
            Some(Probe {
                handle,
                length: hit.time_of_impact - desc.radius,
                point: origin + dir * hit.time_of_impact,
                normal: hit.normal,
            })
        }
        SuspensionCast::Sphere => {
            let ball = Ball::new(desc.radius);
            let (handle, hit) = queries.cast_shape(
                &Pose::from_translation(origin),
                dir,
                &ball,
                ShapeCastOptions {
                    target_distance: 0.,
                    stop_at_penetration: false,
                    max_time_of_impact: desc.rest_length,
                    compute_impact_geometry_on_penetration: true,
                },
            )?;
            Some(Probe {
                handle,
                length: hit.time_of_impact,
                point: hit.witness1,
                normal: hit.normal1,
            })
        }
    }
}

/// Pass 1: wheel geometry and ground probes.
fn probe_wheels(
    core: &Core,
    chassis: &Chassis,
    desc: &VehicleDesc,
    steer_angle: f32,
) -> Vec<Contact> {
    let rot = chassis.pose.rotation;
    let mut contacts: Vec<Contact> = Vec::with_capacity(desc.wheels.len());
    for wd in &desc.wheels {
        let mount = chassis.pose.transform_point(vector(wd.mount));
        let dir = (rot * vector(wd.suspension_dir)).normalize();
        let up = -dir;
        let mut axle = rot * vector(wd.axle);
        if wd.steer {
            axle = steer_rotation(up, steer_angle) * axle;
        }
        let heading = axle.cross(up).normalize_or_zero();
        let found = probe(core, chassis, desc.cast, wd, mount, dir);
        let mut contact = Contact {
            mount,
            dir,
            up,
            axle,
            heading,
            probe: None,
            length: wd.rest_length,
            compression: 0.,
            friction: 0.,
            ground_velocity: Vector::ZERO,
            ground_id: None,
            ground_body: None,
            load: 0.,
        };
        if let Some(p) = &found {
            let collider = core.rapier.colliders.get(p.handle);
            let parent = collider.and_then(|c| c.parent());
            let ground = parent.and_then(|h| core.rapier.bodies.get(h));
            contact.length = p.length.clamp(wd.min_length(), wd.rest_length);
            contact.compression = wd.rest_length - p.length;
            contact.friction = collider.map_or(0., |c| c.friction());
            contact.ground_velocity = ground.map_or(Vector::ZERO, |b| b.velocity_at_point(p.point));
            contact.ground_id = core.collider_body_id(p.handle);
            contact.ground_body = parent.filter(|_| ground.is_some_and(|b| b.is_dynamic()));
        }
        contact.probe = found;
        contacts.push(contact);
    }
    contacts
}

/// Anti-roll bar force per wheel; bars act only while both wheels touch the ground.
fn anti_roll_forces(desc: &VehicleDesc, contacts: &[Contact]) -> Vec<f32> {
    let mut anti_roll = vec![0.; contacts.len()];
    for bar in &desc.anti_roll {
        let (a, b) = (&contacts[bar.wheel_a], &contacts[bar.wheel_b]);
        if a.probe.is_some() && b.probe.is_some() {
            let force = bar.stiffness * (a.compression - b.compression);
            anti_roll[bar.wheel_a] += force;
            anti_roll[bar.wheel_b] -= force;
        }
    }
    anti_roll
}

/// Pass 2: spring, damper and anti-roll forces; sets each contact's tyre load.
fn apply_suspension(
    pass: &Pass<'_>,
    wheels: &mut [Wheel],
    contacts: &mut [Contact],
    forces: &mut Forces,
) {
    let dt = pass.dt;
    let anti_roll = anti_roll_forces(pass.desc, contacts);
    for (index, (wd, contact)) in pass.desc.wheels.iter().zip(contacts).enumerate() {
        let wheel = &mut wheels[index];
        let Some(found) = &contact.probe else {
            wheel.state.suspension_velocity = 0.;
            continue;
        };
        let centre = contact.mount + contact.dir * contact.length;
        let mount_velocity = pass.body.velocity_at_point(contact.mount);
        let extension_rate = (contact.ground_velocity - mount_velocity).dot(contact.dir);
        let compression_rate = -extension_rate;
        let rate = if compression_rate > 0. {
            wd.damping_compression
        } else {
            wd.damping_relaxation
        };
        let limit =
            compression_rate.abs() / (dt * pass.chassis.inv_eff(centre, contact.up) * 4.).max(1e-9);
        let damper = (rate * compression_rate).clamp(-limit, limit);
        let force = (wd.stiffness * contact.compression + damper + anti_roll[index])
            .clamp(0., wd.max_force);
        contact.load = force;
        wheel.state.suspension_velocity = extension_rate;
        wheel.state.suspension_force = force;
        let impulse = contact.up * (force * dt);
        forces.impulses.push((impulse, centre));
        if let Some(handle) = contact.ground_body {
            forces.reactions.push((handle, -impulse, found.point));
        }
    }
}

/// Wheel-side engine speed for `ratio` (rpm), zero in neutral.
fn wheel_rpm(omega_mean: f32, ratio: f32) -> f32 {
    if ratio == 0. {
        0.
    } else {
        (omega_mean * ratio * RAD_S_TO_RPM).max(0.)
    }
}

/// Pedals, gear selection, engine speed and torque, and the differential split.
fn drivetrain(
    v: &mut Vehicle,
    desc: &VehicleDesc,
    speed: f32,
    dt: f32,
    events: &mut Vec<VehicleEventKind>,
) -> Drive {
    let count = desc.wheels.len();
    let driven: Vec<usize> = (0..count).filter(|&i| desc.wheels[i].drive).collect();
    let omega_mean = if driven.is_empty() {
        0.
    } else {
        driven.iter().map(|&i| v.wheels[i].omega).sum::<f32>() / driven.len() as f32
    };
    let gearbox = &desc.gearbox;
    let rpm_now = wheel_rpm(omega_mean, gearbox.overall_ratio(v.gear));
    update_gear(v, gearbox, speed, rpm_now, dt, events);
    let ratio = gearbox.overall_ratio(v.gear);
    let (pedal, brake_pedal) = if v.gear < 0 && gearbox.mode == GearboxMode::Automatic {
        (v.controls.brake, v.controls.throttle)
    } else {
        (v.controls.throttle, v.controls.brake)
    };
    let engine = &desc.engine;
    let wheel_rpm = wheel_rpm(omega_mean, ratio);
    if ratio == 0. {
        let free = engine.idle_rpm + pedal * (engine.max_rpm - engine.idle_rpm) * 0.6;
        let step = 12_000. * dt;
        v.engine_rpm += (free - v.engine_rpm).clamp(-step, step);
    } else {
        v.engine_rpm = wheel_rpm.clamp(engine.idle_rpm, engine.max_rpm * 1.02);
    }
    let crank = engine.torque_at(v.engine_rpm) * pedal * engine.limiter(v.engine_rpm);
    let mut wheel_torque = 0.;
    if ratio != 0. && v.shift_timer <= 0. {
        wheel_torque = crank * ratio * gearbox.efficiency;
        if wheel_rpm > engine.idle_rpm {
            let drag = engine.engine_brake * (v.engine_rpm / engine.max_rpm) * (1. - pedal);
            wheel_torque -= drag * ratio;
        }
    }
    let speeds: Vec<f32> = driven.iter().map(|&i| v.wheels[i].omega).collect();
    let shares = split_torque(desc.differential, wheel_torque, &speeds);
    let locked = desc.differential == DifferentialDesc::Locked;
    if locked && !driven.is_empty() {
        for &i in &driven {
            v.wheels[i].omega = omega_mean;
        }
    }
    let mut torque = vec![0.; count];
    for (&i, &share) in driven.iter().zip(&shares) {
        torque[i] = share;
    }
    Drive {
        crank,
        torque,
        driven,
        brake_pedal,
        locked,
    }
}

/// Pass 3: tyre forces. Returns the net torque on each wheel (drive minus tyre reaction).
fn apply_tyres(
    pass: &Pass<'_>,
    wheels: &mut [Wheel],
    contacts: &[Contact],
    drive: &Drive,
    touching: usize,
    forces: &mut Forces,
) -> Vec<f32> {
    let share = touching.max(1) as f32;
    let mut net_torque = vec![0.; contacts.len()];
    for (index, (wd, contact)) in pass.desc.wheels.iter().zip(contacts).enumerate() {
        let wheel = &mut wheels[index];
        wheel.state.slip_ratio = 0.;
        wheel.state.slip_angle = 0.;
        wheel.state.longitudinal_force = 0.;
        wheel.state.lateral_force = 0.;
        let fx_chassis = tyre_force(pass, wd, wheel, contact, share, forces);
        net_torque[index] = drive.torque[index] - fx_chassis * wd.radius;
        wheel.state.drive_torque = drive.torque[index];
    }
    net_torque
}

/// Tyre force of one wheel in contact; returns the longitudinal force on the chassis.
fn tyre_force(
    pass: &Pass<'_>,
    wd: &WheelDesc,
    wheel: &mut Wheel,
    contact: &Contact,
    share: f32,
    forces: &mut Forces,
) -> f32 {
    let Some(found) = &contact.probe else {
        return 0.;
    };
    let normal = found.normal;
    let heading = (contact.heading - normal * normal.dot(contact.heading)).normalize_or_zero();
    let side = (contact.axle - normal * normal.dot(contact.axle)).normalize_or_zero();
    if contact.load <= 0. || heading == Vector::ZERO || side == Vector::ZERO {
        return 0.;
    }
    let (dt, tyre, chassis) = (pass.dt, &pass.desc.tyre, pass.chassis);
    let velocity = pass.body.velocity_at_point(found.point) - contact.ground_velocity;
    let forward = velocity.dot(heading);
    let sideways = velocity.dot(side);
    let surface = wheel.omega * wd.radius;
    let grip = contact.friction / tyre.reference_surface_friction;
    let mut f = tyre.forces(contact.load, grip, forward, sideways, surface);
    // Never apply more than it takes to cancel the slip within this step.
    let slip = surface - forward;
    let wheel_gain = wd.radius * wd.radius / wd.inertia;
    let fx_cap =
        slip.abs() / (dt * (wheel_gain + chassis.inv_eff(found.point, heading) * share)).max(1e-9);
    let fy_cap = sideways.abs() / (dt * chassis.inv_eff(found.point, side) * share).max(1e-9);
    f.longitudinal = f.longitudinal.clamp(-fx_cap, fx_cap);
    f.lateral = f.lateral.clamp(-fy_cap, fy_cap);
    let rolling = pass.desc.rolling_resistance * contact.load * (forward / ROLLING_SPEED).tanh();
    wheel.state.slip_ratio = f.slip_ratio;
    wheel.state.slip_angle = f.slip_angle;
    wheel.state.longitudinal_force = f.longitudinal - rolling;
    wheel.state.lateral_force = f.lateral;
    let force = heading * (f.longitudinal - rolling) + side * f.lateral;
    forces.impulses.push((force * dt, found.point));
    if let Some(handle) = contact.ground_body {
        forces.reactions.push((handle, -force * dt, found.point));
    }
    f.longitudinal
}

/// New wheel speed after `torque` and a brake torque that cannot reverse the spin.
fn integrate_spin(omega: f32, torque: f32, brake: f32, inertia: f32, dt: f32) -> f32 {
    let free = omega + torque / inertia * dt;
    let stop = brake / inertia * dt;
    let out = if free.abs() <= stop {
        0.
    } else {
        free - stop.copysign(free)
    };
    out.clamp(-MAX_WHEEL_SPEED, MAX_WHEEL_SPEED)
}

/// Wheel dynamics: integrates every wheel's spin under its net and brake torque; driven
/// wheels of a locked differential spin together.
fn integrate_wheels(v: &mut Vehicle, desc: &VehicleDesc, drive: &Drive, net: &[f32], dt: f32) {
    let brake_in = drive.brake_pedal.clamp(0., 1.);
    let handbrake_in = v.controls.handbrake;
    let brake_torque_of = |wd: &WheelDesc| {
        let mut torque = 0.;
        if wd.brake {
            torque += brake_in * wd.brake_torque;
        }
        if wd.handbrake {
            torque += handbrake_in * wd.handbrake_torque;
        }
        torque
    };
    let driven = &drive.driven;
    if drive.locked && !driven.is_empty() {
        let inertia: f32 = driven.iter().map(|&i| desc.wheels[i].inertia).sum();
        let torque: f32 = driven.iter().map(|&i| net[i]).sum();
        let brake: f32 = driven
            .iter()
            .map(|&i| brake_torque_of(&desc.wheels[i]))
            .sum();
        let omega = integrate_spin(v.wheels[driven[0]].omega, torque, brake, inertia, dt);
        for &i in driven {
            v.wheels[i].omega = omega;
        }
    }
    for ((wd, wheel), torque) in desc.wheels.iter().zip(&mut v.wheels).zip(net) {
        if drive.locked && wd.drive {
            continue;
        }
        wheel.omega = integrate_spin(wheel.omega, *torque, brake_torque_of(wd), wd.inertia, dt);
    }
}

/// Applies the collected forces to the chassis and to dynamic ground bodies.
///
/// The chassis receives the forces as user forces so Rapier integrates them together with
/// gravity over the whole step (a lumped impulse would leave a constant velocity error at
/// equilibrium); the vehicle owns the user force and torque of its chassis and rewrites them
/// every step. Ground bodies receive impulses.
fn apply_forces(core: &mut Core, id: u64, forces: Forces, dt: f32) -> Result<()> {
    let body = core.body_mut(id)?;
    body.reset_forces(false);
    body.reset_torques(false);
    for (impulse, point) in &forces.impulses {
        body.add_force_at_point(*impulse / dt, *point, true);
    }
    for (handle, impulse, point) in forces.reactions {
        if let Some(ground) = core.rapier.bodies.get_mut(handle) {
            ground.apply_impulse_at_point(impulse, point, true);
        }
    }
    Ok(())
}

/// Wheel read-back states and contact events.
fn update_wheel_states(
    v: &mut Vehicle,
    desc: &VehicleDesc,
    contacts: &[Contact],
    drive_torque: &[f32],
    dt: f32,
    events: &mut Vec<VehicleEventKind>,
) {
    for (index, (wd, contact)) in desc.wheels.iter().zip(contacts).enumerate() {
        let wheel = &mut v.wheels[index];
        let was_in_contact = wheel.state.in_contact;
        let in_contact = contact.probe.is_some();
        wheel.spin = (wheel.spin + wheel.omega * dt).rem_euclid(std::f32::consts::TAU);
        let state = &mut wheel.state;
        state.in_contact = in_contact;
        state.suspension_length = contact.length;
        state.angular_velocity = wheel.omega;
        state.spin = wheel.spin;
        state.steer_angle = if wd.steer { v.steer_angle } else { 0. };
        state.ground_body = contact.ground_id;
        state.ground_friction = contact.friction;
        if let Some(found) = &contact.probe {
            state.contact_point = found.point.to_array();
            state.contact_normal = found.normal.to_array();
        } else {
            state.suspension_force = 0.;
            state.drive_torque = drive_torque[index];
        }
        if was_in_contact != in_contact {
            events.push(VehicleEventKind::WheelContact {
                wheel: index,
                started: in_contact,
                ground_body: contact.ground_id,
            });
        }
    }
}

/// Airborne tracking: [`VehicleEventKind::Airborne`] after a delay without contact and
/// [`VehicleEventKind::Landed`] on touchdown.
fn update_airborne(
    v: &mut Vehicle,
    touching: usize,
    chassis: &Chassis,
    dt: f32,
    events: &mut Vec<VehicleEventKind>,
) {
    if touching == 0 {
        v.airborne_time += dt;
        if !v.airborne && v.airborne_time >= AIRBORNE_DELAY {
            v.airborne = true;
            events.push(VehicleEventKind::Airborne);
        }
    } else {
        if v.airborne {
            events.push(VehicleEventKind::Landed {
                impact_speed: (-chassis.lin.dot(chassis.up)).max(0.),
            });
        }
        v.airborne = false;
        v.airborne_time = 0.;
    }
}

/// Applies shift requests and the automatic logic, then ticks the shift timers.
fn update_gear(
    v: &mut Vehicle,
    gearbox: &GearboxDesc,
    speed: f32,
    wheel_rpm: f32,
    dt: f32,
    events: &mut Vec<VehicleEventKind>,
) {
    v.shift_timer = (v.shift_timer - dt).max(0.);
    v.cooldown = (v.cooldown - dt).max(0.);
    let top = gearbox.top_gear();
    let (throttle, brake) = (v.controls.throttle, v.controls.brake);
    let mut target = v.gear;
    if let Some(gear) = v.requested_gear.take() {
        target = gear;
    } else if gearbox.mode == GearboxMode::Manual {
        if v.shift_up {
            target = (v.gear + 1).min(top);
        } else if v.shift_down {
            target = (v.gear - 1).max(-1);
        }
    } else if v.gear >= 0 {
        if brake > PEDAL && throttle < PEDAL && speed < 0.5 {
            target = -1;
        } else if v.gear == 0 {
            if throttle > PEDAL {
                target = 1;
            }
        } else if v.cooldown <= 0. {
            if wheel_rpm >= gearbox.up_shift_rpm && v.gear < top {
                target = v.gear + 1;
            } else if wheel_rpm <= gearbox.down_shift_rpm && v.gear > 1 {
                target = v.gear - 1;
            }
        }
    } else if throttle > PEDAL && brake < PEDAL && speed > -0.5 {
        target = 1;
    }
    v.shift_up = false;
    v.shift_down = false;
    if target != v.gear {
        events.push(VehicleEventKind::GearChanged {
            from: v.gear,
            to: target,
        });
        if v.gear >= 1 && target >= 1 {
            v.shift_timer = gearbox.shift_time;
        }
        v.cooldown = SHIFT_COOLDOWN.max(gearbox.shift_time);
        v.gear = target;
    }
}
