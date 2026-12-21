//! Vehicle descriptors, driver controls, read-back states and events.
use super::*;

/// How a wheel looks for the ground.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SuspensionCast {
    /// A ray from the mount point along the suspension direction (cheapest).
    #[default]
    Ray,
    /// A sphere of the wheel radius swept along the suspension direction; rides over curbs
    /// and gaps a ray falls into, at a higher cost.
    Sphere,
}

/// One wheel with its suspension. Lengths are meters, forces newtons, torques N m. Vectors
/// are in the chassis frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelDesc {
    /// Top of the suspension.
    pub mount: Position,
    /// Direction the wheel extends from the mount toward the ground. Default -Y.
    pub suspension_dir: Position,
    /// Spin axis. The wheel rolls forward for positive spin when `axle x up` (with `up` =
    /// `-suspension_dir`) is the vehicle forward direction. Default +X for forward +Z.
    pub axle: Position,
    /// Wheel radius in meters (`0.02..=2`).
    pub radius: f32,
    /// Spring length with no load (fully extended).
    pub rest_length: f32,
    /// Compression the suspension can travel; the shortest length is `rest_length -
    /// max_travel`.
    pub max_travel: f32,
    /// Spring rate in N/m.
    pub stiffness: f32,
    /// Damper rate in N s/m while compressing.
    pub damping_compression: f32,
    /// Damper rate in N s/m while extending.
    pub damping_relaxation: f32,
    /// Largest suspension force (N).
    pub max_force: f32,
    /// Rotational inertia of wheel plus tyre about the axle (kg m^2).
    pub inertia: f32,
    /// The wheel turns with the steering input.
    pub steer: bool,
    /// The drivetrain drives the wheel.
    pub drive: bool,
    /// The brake pedal acts on the wheel.
    pub brake: bool,
    /// The handbrake acts on the wheel.
    pub handbrake: bool,
    /// Brake torque at full pedal (N m); only used when `brake` is set.
    pub brake_torque: f32,
    /// Torque at full handbrake (N m); only used when `handbrake` is set.
    pub handbrake_torque: f32,
}
impl Default for WheelDesc {
    fn default() -> Self {
        Self {
            mount: [0.; 3],
            suspension_dir: [0., -1., 0.],
            axle: [1., 0., 0.],
            radius: 0.34,
            rest_length: 0.3,
            max_travel: 0.2,
            stiffness: 35_000.,
            damping_compression: 3_000.,
            damping_relaxation: 4_000.,
            max_force: 60_000.,
            inertia: 1.5,
            steer: false,
            drive: false,
            brake: true,
            handbrake: false,
            brake_torque: 2_500.,
            handbrake_torque: 3_500.,
        }
    }
}
impl WheelDesc {
    /// Checks the wheel and returns it with unit suspension direction and an axle made
    /// perpendicular to it.
    pub(super) fn validate(self) -> Result<Self> {
        let finite = crate::finite(&self.mount)
            && crate::finite(&self.suspension_dir)
            && crate::finite(&self.axle);
        let dir = vector(self.suspension_dir);
        let axle = vector(self.axle);
        let ok = finite
            && dir.length() > 1e-3
            && axle.length() > 1e-3
            && (0.02..=2.).contains(&self.radius)
            && (0.01..=2.).contains(&self.rest_length)
            && self.max_travel.is_finite()
            && self.max_travel > 0.001
            && self.max_travel <= self.rest_length
            && (100. ..=1e7).contains(&self.stiffness)
            && (0. ..=1e6).contains(&self.damping_compression)
            && (0. ..=1e6).contains(&self.damping_relaxation)
            && (1. ..=1e7).contains(&self.max_force)
            && (0.001..=1e4).contains(&self.inertia)
            && (0. ..=1e5).contains(&self.brake_torque)
            && (0. ..=1e5).contains(&self.handbrake_torque);
        if !ok {
            return Err(Error::Invalid("invalid vehicle wheel"));
        }
        let dir = dir.normalize();
        let up = -dir;
        let axle = (axle - up * axle.dot(up)).normalize_or_zero();
        if axle == Vector::ZERO {
            return Err(Error::Invalid(
                "wheel axle must not be parallel to the suspension",
            ));
        }
        Ok(Self {
            suspension_dir: dir.to_array(),
            axle: axle.to_array(),
            ..self
        })
    }
    pub(super) fn min_length(&self) -> f32 {
        self.rest_length - self.max_travel
    }
}

/// Steering limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SteeringDesc {
    /// Steer angle at full input and low speed (radians, `0..=pi/2`).
    pub max_angle: f32,
    /// Speed (m/s) at which the angle has been reduced to `min_factor` of `max_angle`; the
    /// reduction is linear from zero speed. `0` disables the reduction.
    pub reduction_speed: f32,
    /// Fraction of `max_angle` left at `reduction_speed` and above (`0..=1`).
    pub min_factor: f32,
    /// Largest steer angle change in rad/s (`0.01..=100`).
    pub rate: f32,
}
impl Default for SteeringDesc {
    fn default() -> Self {
        Self {
            max_angle: 0.55,
            reduction_speed: 40.,
            min_factor: 0.25,
            rate: 3.,
        }
    }
}
impl SteeringDesc {
    pub(super) fn validate(self) -> Result<Self> {
        let ok = (0. ..=std::f32::consts::FRAC_PI_2).contains(&self.max_angle)
            && (0. ..=1e4).contains(&self.reduction_speed)
            && (0. ..=1.).contains(&self.min_factor)
            && (0.01..=100.).contains(&self.rate);
        if !ok {
            return Err(Error::Invalid("invalid steering settings"));
        }
        Ok(self)
    }
}

/// Anti-roll bar joining two wheels: pushes the more compressed wheel up and the other down
/// with `stiffness * (compression_a - compression_b)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AntiRollBar {
    /// Index of the first wheel in [`VehicleDesc::wheels`].
    pub wheel_a: usize,
    /// Index of the second wheel; differs from `wheel_a`.
    pub wheel_b: usize,
    /// N/m (`0..=1e7`).
    pub stiffness: f32,
}

/// Everything that describes a vehicle besides its chassis body.
#[derive(Clone, Debug, PartialEq)]
pub struct VehicleDesc {
    /// 2..=[`MAX_WHEELS`] wheels.
    pub wheels: Vec<WheelDesc>,
    /// Tyre model shared by every wheel.
    pub tyre: TyreDesc,
    /// Engine torque curve and speed limits.
    pub engine: EngineDesc,
    /// Gear ratios and shift behaviour.
    pub gearbox: GearboxDesc,
    /// How drive torque is split between driven wheels.
    pub differential: DifferentialDesc,
    /// Steering limits.
    pub steering: SteeringDesc,
    /// Up to [`MAX_ANTI_ROLL_BARS`] anti-roll bars.
    pub anti_roll: Vec<AntiRollBar>,
    /// How wheels probe for the ground.
    pub cast: SuspensionCast,
    /// Vehicle forward direction in the chassis frame (default +Z).
    pub forward: Position,
    /// Aerodynamic drag in N per (m/s)^2 (`0.5 * rho * Cd * A`, `0..=1e4`).
    pub drag: f32,
    /// Downforce along the chassis up in N per (m/s)^2 (`0..=1e4`).
    pub downforce: f32,
    /// Rolling resistance coefficient: a force of `coefficient * load` against the motion of
    /// each wheel in contact (`0..=0.5`).
    pub rolling_resistance: f32,
}
impl Default for VehicleDesc {
    fn default() -> Self {
        Self {
            wheels: Vec::new(),
            tyre: TyreDesc::default(),
            engine: EngineDesc::default(),
            gearbox: GearboxDesc::default(),
            differential: DifferentialDesc::Open,
            steering: SteeringDesc::default(),
            anti_roll: Vec::new(),
            cast: SuspensionCast::Ray,
            forward: [0., 0., 1.],
            drag: 0.4,
            downforce: 0.,
            rolling_resistance: 0.012,
        }
    }
}
impl VehicleDesc {
    /// Checks every field; directions are normalized.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when the wheel count, a wheel, the forward direction, the tyre,
    /// engine, gearbox, differential, steering, an anti-roll bar or the aerodynamics are out
    /// of range.
    pub fn validate(mut self) -> Result<Self> {
        if !(2..=MAX_WHEELS).contains(&self.wheels.len()) {
            return Err(Error::Invalid("a vehicle needs 2 to 16 wheels"));
        }
        let forward = vector(self.forward);
        if !crate::finite(&self.forward) || forward.length() < 1e-3 {
            return Err(Error::Invalid("invalid vehicle forward direction"));
        }
        let forward = forward.normalize();
        self.forward = forward.to_array();
        for wheel in &mut self.wheels {
            *wheel = wheel.validate()?;
            let up = -vector(wheel.suspension_dir);
            if vector(wheel.axle).cross(up).dot(forward) < 0.5 {
                return Err(Error::Invalid(
                    "wheel axle x up must point along the vehicle forward direction",
                ));
            }
        }
        self.tyre = self.tyre.validate()?;
        self.engine = self.engine.validate()?;
        self.gearbox = self.gearbox.validate()?;
        self.differential = self.differential.validate()?;
        self.steering = self.steering.validate()?;
        if self.anti_roll.len() > MAX_ANTI_ROLL_BARS
            || self.anti_roll.iter().any(|bar| {
                bar.wheel_a >= self.wheels.len()
                    || bar.wheel_b >= self.wheels.len()
                    || bar.wheel_a == bar.wheel_b
                    || !bar.stiffness.is_finite()
                    || !(0. ..=1e7).contains(&bar.stiffness)
            })
        {
            return Err(Error::Invalid("invalid anti-roll bar"));
        }
        let ok = (0. ..=1e4).contains(&self.drag)
            && (0. ..=1e4).contains(&self.downforce)
            && (0. ..=0.5).contains(&self.rolling_resistance);
        if !ok {
            return Err(Error::Invalid(
                "invalid vehicle aerodynamics or rolling resistance",
            ));
        }
        Ok(self)
    }
    /// Unit vector pointing up in the chassis frame (opposite the mean suspension direction).
    pub(super) fn up(&self) -> Vector {
        let sum = self
            .wheels
            .iter()
            .fold(Vector::ZERO, |sum, w| sum - vector(w.suspension_dir));
        sum.normalize_or_zero()
    }
}

/// Driver inputs. Pedals are `0..=1`, steering `-1..=1` (positive turns right, toward
/// `forward x up`... that is, to the driver's right).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VehicleControls {
    /// Throttle pedal, `0..=1`.
    pub throttle: f32,
    /// Brake pedal, `0..=1`.
    pub brake: f32,
    /// Steering, `-1..=1`; positive turns right.
    pub steer: f32,
    /// Handbrake lever, `0..=1`.
    pub handbrake: f32,
}
impl VehicleControls {
    /// Checks that pedals are in `0..=1` and steering in `-1..=1`.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when an input is non-finite or out of range.
    pub fn validate(self) -> Result<Self> {
        let pedal = |v: f32| v.is_finite() && (0. ..=1.).contains(&v);
        if !(pedal(self.throttle)
            && pedal(self.brake)
            && pedal(self.handbrake)
            && self.steer.is_finite()
            && (-1. ..=1.).contains(&self.steer))
        {
            return Err(Error::Invalid("invalid vehicle controls"));
        }
        Ok(self)
    }
}

/// Read-back of one wheel after the last step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelState {
    /// The wheel touched the ground this step.
    pub in_contact: bool,
    /// Current suspension length (m), `rest_length - max_travel..=rest_length`.
    pub suspension_length: f32,
    /// Rate of change of the suspension length (m/s, negative while compressing).
    pub suspension_velocity: f32,
    /// Spring plus damper force pushing the chassis up (N); the tyre normal load.
    pub suspension_force: f32,
    /// Slip ratio the tyre model used.
    pub slip_ratio: f32,
    /// Slip angle (rad) the tyre model used.
    pub slip_angle: f32,
    /// Force along the wheel heading on the chassis (N).
    pub longitudinal_force: f32,
    /// Force along the axle on the chassis (N).
    pub lateral_force: f32,
    /// Rotation speed about the axle (rad/s, positive rolls forward).
    pub angular_velocity: f32,
    /// Accumulated spin angle in `0..2pi`.
    pub spin: f32,
    /// Steer angle in radians (zero for wheels that do not steer).
    pub steer_angle: f32,
    /// Drive torque the wheel received this step (N m).
    pub drive_torque: f32,
    /// World contact point of the last contact.
    pub contact_point: Position,
    /// World ground normal of the last contact.
    pub contact_normal: Position,
    /// Application body under the wheel, if it is one.
    pub ground_body: Option<u64>,
    /// Collider friction of the surface under the wheel.
    pub ground_friction: f32,
    /// World position of the wheel centre.
    pub position: Position,
    /// World orientation of the wheel (chassis * steer * spin); the pose a wheel mesh whose
    /// rolling axis is the chassis X axis should be drawn with.
    pub rotation: Orientation,
    /// Orientation relative to the chassis (steer * spin), for child entities.
    pub local_rotation: Orientation,
    /// Wheel centre in the chassis frame.
    pub local_position: Position,
}

/// Read-back of the vehicle after the last step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VehicleState {
    /// Speed along the vehicle forward direction (m/s, negative when reversing).
    pub speed: f32,
    /// Speed along the chassis side axis (m/s).
    pub lateral_speed: f32,
    /// Engine speed in rpm.
    pub engine_rpm: f32,
    /// Engine torque at the crank (N m), after the pedal and rev limiter.
    pub engine_torque: f32,
    /// `-1` reverse, `0` neutral, `1..` forward.
    pub gear: i32,
    /// Torque is cut for a gear change.
    pub shifting: bool,
    /// Steer angle of steering wheels in radians.
    pub steer_angle: f32,
    /// Number of wheels touching the ground.
    pub wheels_in_contact: usize,
    /// No wheel has touched the ground for a short while.
    pub airborne: bool,
}

/// A change worth reporting.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum VehicleEventKind {
    /// The gear changed.
    GearChanged {
        /// Previous gear.
        from: i32,
        /// New gear.
        to: i32,
    },
    /// A wheel started (`started`) or stopped touching the ground.
    WheelContact {
        /// Wheel index.
        wheel: usize,
        /// `true` on touchdown, `false` on lift-off.
        started: bool,
        /// Application body under the wheel, if it is one.
        ground_body: Option<u64>,
    },
    /// No wheel touched the ground for more than 0.1 s.
    Airborne,
    /// Wheels touched down again after [`VehicleEventKind::Airborne`]; `impact_speed` is the
    /// downward speed in m/s.
    Landed {
        /// Downward speed at touchdown in m/s.
        impact_speed: f32,
    },
}
/// A vehicle event, from [`World::drain_vehicle_events`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VehicleEvent {
    /// Vehicle (chassis body) ID.
    pub id: u64,
    /// What happened.
    pub kind: VehicleEventKind,
}
