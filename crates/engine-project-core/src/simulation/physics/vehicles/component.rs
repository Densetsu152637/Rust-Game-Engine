//! Authored `engine.Vehicle3D` data, its engine-physics description and the descriptor.
use crate::Result;
use crate::simulation::errors::{invalid, mapped};
use bevy_ecs::prelude::*;
use engine_physics::dim3;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Most wheels per vehicle.
pub const MAX_WHEELS: usize = dim3::MAX_WHEELS;

/// One pacejka axis (`sin(C atan(B x - E (B x - atan(B x))))`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CurveSettings {
    /// Stiffness factor `B`.
    pub b: f32,
    /// Shape factor `C`.
    pub c: f32,
    /// Curvature factor `E`.
    pub e: f32,
}
impl From<dim3::PacejkaAxis> for CurveSettings {
    fn from(a: dim3::PacejkaAxis) -> Self {
        Self {
            b: a.b,
            c: a.c,
            e: a.e,
        }
    }
}
impl Default for CurveSettings {
    fn default() -> Self {
        dim3::TyreDesc::default().longitudinal.into()
    }
}
impl From<CurveSettings> for dim3::PacejkaAxis {
    fn from(c: CurveSettings) -> Self {
        Self {
            b: c.b,
            c: c.c,
            e: c.e,
        }
    }
}

/// Slip-based tyre model shared by all wheels (see `docs/physics-vehicles.md#tyre-model`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TyreSettings {
    /// Force curve over the slip ratio.
    pub longitudinal: CurveSettings,
    /// Force curve over the slip angle.
    pub lateral: CurveSettings,
    /// Peak friction coefficient at the nominal load on a reference surface.
    pub friction: f32,
    /// Lateral peak as a fraction of the longitudinal peak.
    pub lateral_scale: f32,
    /// Normal load in newtons at which `friction` applies.
    pub nominal_load: f32,
    /// Fractional loss of friction per unit of extra relative load.
    pub load_sensitivity: f32,
    /// Collider friction treated as the reference surface.
    pub reference_surface_friction: f32,
    /// Speed in m/s below which slip is computed against this speed instead of the true one.
    pub low_speed: f32,
}
impl Default for TyreSettings {
    fn default() -> Self {
        let d = dim3::TyreDesc::default();
        Self {
            longitudinal: d.longitudinal.into(),
            lateral: d.lateral.into(),
            friction: d.friction,
            lateral_scale: d.lateral_scale,
            nominal_load: d.nominal_load,
            load_sensitivity: d.load_sensitivity,
            reference_surface_friction: d.reference_surface_friction,
            low_speed: d.low_speed,
        }
    }
}
impl From<TyreSettings> for dim3::TyreDesc {
    fn from(t: TyreSettings) -> Self {
        Self {
            longitudinal: t.longitudinal.into(),
            lateral: t.lateral.into(),
            friction: t.friction,
            lateral_scale: t.lateral_scale,
            nominal_load: t.nominal_load,
            load_sensitivity: t.load_sensitivity,
            reference_surface_friction: t.reference_surface_friction,
            low_speed: t.low_speed,
        }
    }
}

/// Engine torque curve and limits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EngineSettings {
    /// `[rpm, torque in N m]` samples at full throttle, ascending in rpm.
    pub torque_curve: Vec<[f32; 2]>,
    /// Lowest engine speed in rpm.
    pub idle_rpm: f32,
    /// Rev limiter speed in rpm.
    pub max_rpm: f32,
    /// Closed-throttle drag torque in N m at `max_rpm`.
    pub engine_brake: f32,
}
impl Default for EngineSettings {
    fn default() -> Self {
        let d = dim3::EngineDesc::default();
        Self {
            torque_curve: d.torque_curve,
            idle_rpm: d.idle_rpm,
            max_rpm: d.max_rpm,
            engine_brake: d.engine_brake,
        }
    }
}

/// Who changes gear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GearMode {
    /// Shift by the rpm thresholds.
    #[default]
    Automatic,
    /// Shift only on request.
    Manual,
}

/// Gear ratios and automatic shifting thresholds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GearboxSettings {
    /// Automatic or manual shifting.
    pub mode: GearMode,
    /// Forward gear ratios.
    pub forward: Vec<f32>,
    /// Reverse ratio as a positive magnitude.
    pub reverse: f32,
    /// Final drive ratio.
    pub final_drive: f32,
    /// Mechanical efficiency of the driveline.
    pub efficiency: f32,
    /// Automatic: shift up at or above this rpm.
    pub up_shift_rpm: f32,
    /// Automatic: shift down at or below this rpm.
    pub down_shift_rpm: f32,
    /// Seconds of torque cut per shift.
    pub shift_time: f32,
}
impl Default for GearboxSettings {
    fn default() -> Self {
        let d = dim3::GearboxDesc::default();
        Self {
            mode: GearMode::Automatic,
            forward: d.forward,
            reverse: d.reverse,
            final_drive: d.final_drive,
            efficiency: d.efficiency,
            up_shift_rpm: d.up_shift_rpm,
            down_shift_rpm: d.down_shift_rpm,
            shift_time: d.shift_time,
        }
    }
}

/// Differential type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DifferentialKind {
    /// Equal torque to every driven wheel.
    #[default]
    Open,
    /// All driven wheels turn at one speed.
    Locked,
    /// Open differential plus a clutch pack that moves torque to the slower wheel.
    LimitedSlip,
}
/// How drive torque is split between driven wheels. `preload`, `viscous` and `max_torque`
/// only apply to `limited_slip`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DifferentialSettings {
    /// Differential type.
    pub kind: DifferentialKind,
    /// Torque in N m transferred once the wheels differ in speed.
    pub preload: f32,
    /// Extra N m per rad/s of speed difference.
    pub viscous: f32,
    /// Largest transferred torque in N m.
    pub max_torque: f32,
}
impl Default for DifferentialSettings {
    fn default() -> Self {
        Self {
            kind: DifferentialKind::Open,
            preload: 50.,
            viscous: 10.,
            max_torque: 400.,
        }
    }
}

/// Steering limits (see `docs/physics-vehicles.md#steering`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SteeringSettings {
    /// Steer angle in radians at full input and low speed.
    pub max_angle: f32,
    /// Speed in m/s at which the angle has dropped to `min_factor`; 0 disables the reduction.
    pub reduction_speed: f32,
    /// Fraction of `max_angle` left at `reduction_speed` and above.
    pub min_factor: f32,
    /// Largest steer angle change in rad/s.
    pub rate: f32,
}
impl Default for SteeringSettings {
    fn default() -> Self {
        let d = dim3::SteeringDesc::default();
        Self {
            max_angle: d.max_angle,
            reduction_speed: d.reduction_speed,
            min_factor: d.min_factor,
            rate: d.rate,
        }
    }
}

/// Anti-roll bar joining two wheels by index.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AntiRollSettings {
    /// Index of the first wheel.
    pub wheel_a: u32,
    /// Index of the second wheel.
    pub wheel_b: u32,
    /// Bar stiffness in N/m.
    pub stiffness: f32,
}
impl Default for AntiRollSettings {
    fn default() -> Self {
        Self {
            wheel_a: 0,
            wheel_b: 1,
            stiffness: 20_000.,
        }
    }
}

/// Suspension probe shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CastKind {
    /// A ray from the mount along the suspension direction.
    #[default]
    Ray,
    /// A sphere of the wheel radius swept along the suspension direction.
    Sphere,
}

/// One wheel. Vectors are in the chassis frame, lengths in meters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WheelSettings {
    /// Top of the suspension.
    pub mount: [f32; 3],
    /// Direction the wheel extends from the mount toward the ground.
    pub suspension_dir: [f32; 3],
    /// Spin axis of the wheel.
    pub axle: [f32; 3],
    /// Wheel radius.
    pub radius: f32,
    /// Spring length with no load.
    pub rest_length: f32,
    /// Compression the suspension can travel.
    pub max_travel: f32,
    /// Spring rate in N/m.
    pub stiffness: f32,
    /// Damper rate in N s/m while compressing.
    pub damping_compression: f32,
    /// Damper rate in N s/m while extending.
    pub damping_relaxation: f32,
    /// Largest suspension force in newtons.
    pub max_force: f32,
    /// Rotational inertia of wheel and tyre about the axle, in kg m^2.
    pub inertia: f32,
    /// The wheel turns with the steering input.
    pub steer: bool,
    /// The drivetrain drives the wheel.
    pub drive: bool,
    /// The brake pedal acts on the wheel.
    pub brake: bool,
    /// The handbrake acts on the wheel.
    pub handbrake: bool,
    /// Brake torque at full pedal, in N m.
    pub brake_torque: f32,
    /// Torque at full handbrake, in N m.
    pub handbrake_torque: f32,
    /// Entity id of a visual that receives this wheel's pose (position, steer and spin)
    /// after every physics step. Usually a child of the chassis.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
}
impl Default for WheelSettings {
    fn default() -> Self {
        let d = dim3::WheelDesc::default();
        Self {
            mount: d.mount,
            suspension_dir: d.suspension_dir,
            axle: d.axle,
            radius: d.radius,
            rest_length: d.rest_length,
            max_travel: d.max_travel,
            stiffness: d.stiffness,
            damping_compression: d.damping_compression,
            damping_relaxation: d.damping_relaxation,
            max_force: d.max_force,
            inertia: d.inertia,
            steer: d.steer,
            drive: d.drive,
            brake: d.brake,
            handbrake: d.handbrake,
            brake_torque: d.brake_torque,
            handbrake_torque: d.handbrake_torque,
            entity: None,
        }
    }
}
impl From<&WheelSettings> for dim3::WheelDesc {
    fn from(w: &WheelSettings) -> Self {
        Self {
            mount: w.mount,
            suspension_dir: w.suspension_dir,
            axle: w.axle,
            radius: w.radius,
            rest_length: w.rest_length,
            max_travel: w.max_travel,
            stiffness: w.stiffness,
            damping_compression: w.damping_compression,
            damping_relaxation: w.damping_relaxation,
            max_force: w.max_force,
            inertia: w.inertia,
            steer: w.steer,
            drive: w.drive,
            brake: w.brake,
            handbrake: w.handbrake,
            brake_torque: w.brake_torque,
            handbrake_torque: w.handbrake_torque,
        }
    }
}

/// Gameplay action names that drive the vehicle; an empty name is unbound. Pedals and the two
/// steering actions read the action's analog value (actions are `0..=1`; a stick axis is bound
/// to a positive and a negative action) or 1 while held; the shift actions fire on the press.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputMapping {
    /// Throttle action.
    pub throttle: String,
    /// Brake action.
    pub brake: String,
    /// Steer-left action.
    pub steer_left: String,
    /// Steer-right action.
    pub steer_right: String,
    /// Handbrake action.
    pub handbrake: String,
    /// Shift-up action.
    pub shift_up: String,
    /// Shift-down action.
    pub shift_down: String,
}
impl Default for InputMapping {
    fn default() -> Self {
        let name = |s: &str| s.to_owned();
        Self {
            throttle: name("throttle"),
            brake: name("brake"),
            steer_left: name("steer_left"),
            steer_right: name("steer_right"),
            handbrake: name("handbrake"),
            shift_up: name("shift_up"),
            shift_down: name("shift_down"),
        }
    }
}

fn default_wheels() -> Vec<WheelSettings> {
    let wheel = |x: f32, z: f32, steer: bool, drive: bool| WheelSettings {
        mount: [x, 0., z],
        steer,
        drive,
        ..Default::default()
    };
    vec![
        wheel(-0.8, 1.3, true, false),
        wheel(0.8, 1.3, true, false),
        wheel(-0.8, -1.3, false, true),
        wheel(0.8, -1.3, false, true),
    ]
}

/// Authored raycast vehicle. Requires a dynamic `engine.PhysicsBody3D` on the same entity.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Vehicle3D {
    /// The wheels, at most [`MAX_WHEELS`].
    pub wheels: Vec<WheelSettings>,
    /// Tyre model shared by every wheel.
    pub tyre: TyreSettings,
    /// Engine torque curve and limits.
    pub engine: EngineSettings,
    /// Gear ratios and shifting.
    pub gearbox: GearboxSettings,
    /// Torque split between driven wheels.
    pub differential: DifferentialSettings,
    /// Steering limits.
    pub steering: SteeringSettings,
    /// Anti-roll bars.
    pub anti_roll: Vec<AntiRollSettings>,
    /// How wheels probe for the ground.
    pub suspension_cast: CastKind,
    /// Vehicle forward direction in the chassis frame.
    pub forward: [f32; 3],
    /// Aerodynamic drag in N per (m/s)^2.
    pub drag: f32,
    /// Downforce in N per (m/s)^2.
    pub downforce: f32,
    /// Rolling resistance coefficient.
    pub rolling_resistance: f32,
    /// Set the wheels spinning at the chassis speed when the vehicle is created, so a vehicle
    /// spawned with a velocity does not start with locked tyres.
    pub spawn_rolling: bool,
    /// Gameplay actions that drive the vehicle.
    pub input: InputMapping,
    /// Direct controls (`0..=1`), combined with the mapped actions by taking the larger.
    pub throttle: f32,
    /// Direct brake control, `0..=1`.
    pub brake: f32,
    /// Direct handbrake control, `0..=1`.
    pub handbrake: f32,
    /// Direct steering (`-1..=1`, positive turns right), added to the mapped steering.
    pub steer: f32,
    /// Increment to request one gear up / down (manual gearbox).
    pub shift_up: u64,
    /// Increment to request one gear down (manual gearbox).
    pub shift_down: u64,
}
impl Default for Vehicle3D {
    fn default() -> Self {
        Self {
            wheels: default_wheels(),
            tyre: TyreSettings::default(),
            engine: EngineSettings::default(),
            gearbox: GearboxSettings::default(),
            differential: DifferentialSettings::default(),
            steering: SteeringSettings::default(),
            anti_roll: vec![],
            suspension_cast: CastKind::Ray,
            forward: [0., 0., 1.],
            drag: 0.4,
            downforce: 0.,
            rolling_resistance: 0.012,
            spawn_rolling: false,
            input: InputMapping::default(),
            throttle: 0.,
            brake: 0.,
            handbrake: 0.,
            steer: 0.,
            shift_up: 0,
            shift_down: 0,
        }
    }
}
impl Vehicle3D {
    /// The engine-physics description of this vehicle.
    ///
    /// # Errors
    /// Returns `simulation.invalid` when there are more than [`MAX_WHEELS`] wheels or
    /// `engine-physics` rejects the description.
    #[doc(hidden)]
    pub fn desc(&self) -> Result<dim3::VehicleDesc> {
        if self.wheels.len() > MAX_WHEELS {
            return Err(invalid("A vehicle has at most 16 wheels"));
        }
        let differential = match self.differential.kind {
            DifferentialKind::Open => dim3::DifferentialDesc::Open,
            DifferentialKind::Locked => dim3::DifferentialDesc::Locked,
            DifferentialKind::LimitedSlip => dim3::DifferentialDesc::LimitedSlip {
                preload: self.differential.preload,
                viscous: self.differential.viscous,
                max_torque: self.differential.max_torque,
            },
        };
        let desc = dim3::VehicleDesc {
            wheels: self.wheels.iter().map(Into::into).collect(),
            tyre: self.tyre.into(),
            engine: dim3::EngineDesc {
                torque_curve: self.engine.torque_curve.clone(),
                idle_rpm: self.engine.idle_rpm,
                max_rpm: self.engine.max_rpm,
                engine_brake: self.engine.engine_brake,
            },
            gearbox: dim3::GearboxDesc {
                forward: self.gearbox.forward.clone(),
                reverse: self.gearbox.reverse,
                final_drive: self.gearbox.final_drive,
                efficiency: self.gearbox.efficiency,
                mode: match self.gearbox.mode {
                    GearMode::Automatic => dim3::GearboxMode::Automatic,
                    GearMode::Manual => dim3::GearboxMode::Manual,
                },
                up_shift_rpm: self.gearbox.up_shift_rpm,
                down_shift_rpm: self.gearbox.down_shift_rpm,
                shift_time: self.gearbox.shift_time,
            },
            differential,
            steering: dim3::SteeringDesc {
                max_angle: self.steering.max_angle,
                reduction_speed: self.steering.reduction_speed,
                min_factor: self.steering.min_factor,
                rate: self.steering.rate,
            },
            anti_roll: self
                .anti_roll
                .iter()
                .map(|bar| dim3::AntiRollBar {
                    wheel_a: bar.wheel_a as usize,
                    wheel_b: bar.wheel_b as usize,
                    stiffness: bar.stiffness,
                })
                .collect(),
            cast: match self.suspension_cast {
                CastKind::Ray => dim3::SuspensionCast::Ray,
                CastKind::Sphere => dim3::SuspensionCast::Sphere,
            },
            forward: self.forward,
            drag: self.drag,
            downforce: self.downforce,
            rolling_resistance: self.rolling_resistance,
        };
        desc.validate().map_err(mapped)
    }
    /// The direct controls as engine-physics controls.
    ///
    /// # Errors
    /// Returns `simulation.invalid` when a direct control is outside its range.
    #[doc(hidden)]
    pub fn direct(&self) -> Result<dim3::VehicleControls> {
        dim3::VehicleControls {
            throttle: self.throttle,
            brake: self.brake,
            steer: self.steer,
            handbrake: self.handbrake,
        }
        .validate()
        .map_err(|_| invalid("Vehicle throttle, brake and handbrake are 0..1, steer is -1..1"))
    }
}

/// Schema of `engine.Vehicle3D`.
fn schema() -> serde_json::Value {
    let vector =
        |n: usize| json!({"type":"array","items":{"type":"number"},"minItems":n,"maxItems":n});
    let number = |min: f64, max: f64, doc: &str| json!({"type":"number","minimum":min,"maximum":max,"description":doc});
    let curve = |doc: &str| {
        json!({"type":"object","additionalProperties":false,"description":doc,"properties":{
            "b":number(0.1, 100., "Stiffness factor B."),
            "c":number(1.05, 2., "Shape factor C."),
            "e":number(-10., 1., "Curvature factor E.")}})
    };
    let tyre = json!({"type":"object","additionalProperties":false,"properties":{
        "longitudinal":curve("Pacejka axis over the slip ratio."),
        "lateral":curve("Pacejka axis over the slip angle (radians)."),
        "friction":number(0.05, 5., "Peak friction coefficient at the nominal load on the reference surface."),
        "lateral_scale":number(0.2, 2., "Lateral peak as a fraction of the longitudinal peak."),
        "nominal_load":number(1., 1e6, "Normal load in N at which friction applies."),
        "load_sensitivity":number(0., 1., "Fractional friction loss per unit of extra relative load."),
        "reference_surface_friction":number(0.01, 100., "Collider friction treated as the reference surface."),
        "low_speed":number(0.05, 10., "Speed below which slip is computed against this speed.")}});
    let engine = json!({"type":"object","additionalProperties":false,"properties":{
        "torque_curve":{"type":"array","minItems":2,"maxItems":dim3::MAX_TORQUE_SAMPLES,
            "items":vector(2),"description":"[rpm, N m] samples at full throttle, ascending in rpm."},
        "idle_rpm":number(100., 20_000., "Idle speed."),
        "max_rpm":number(200., 50_000., "Rev limiter speed."),
        "engine_brake":number(0., 1e5, "Closed-throttle drag torque in N m at max_rpm.")}});
    let gearbox = json!({"type":"object","additionalProperties":false,"properties":{
        "mode":{"type":"string","enum":["automatic","manual"]},
        "forward":{"type":"array","minItems":1,"maxItems":dim3::MAX_GEARS,
            "items":number(0.1, 30., "Forward gear ratio.")},
        "reverse":number(0.1, 30., "Reverse ratio (positive magnitude)."),
        "final_drive":number(0.1, 30., "Final drive ratio."),
        "efficiency":number(0.1, 1., "Driveline efficiency."),
        "up_shift_rpm":number(0., 50_000., "Automatic upshift speed."),
        "down_shift_rpm":number(0., 50_000., "Automatic downshift speed."),
        "shift_time":number(0., 5., "Seconds of torque cut per shift.")}});
    let differential = json!({"type":"object","additionalProperties":false,"properties":{
        "kind":{"type":"string","enum":["open","locked","limited_slip"]},
        "preload":number(0., 1e5, "limited_slip: constant transfer torque in N m."),
        "viscous":number(0., 1e5, "limited_slip: transfer N m per rad/s of speed difference."),
        "max_torque":number(0., 1e5, "limited_slip: largest transfer torque in N m.")}});
    let steering = json!({"type":"object","additionalProperties":false,"properties":{
        "max_angle":number(0., std::f64::consts::FRAC_PI_2, "Steer angle at full input, radians."),
        "reduction_speed":number(0., 1e4, "Speed at which the angle is reduced to min_factor; 0 disables."),
        "min_factor":number(0., 1., "Fraction of max_angle left at reduction_speed."),
        "rate":number(0.01, 100., "Largest steer angle change in rad/s.")}});
    let wheel = json!({"type":"object","additionalProperties":false,"properties":{
        "mount":vector(3),"suspension_dir":vector(3),"axle":vector(3),
        "radius":number(0.02, 2., "Wheel radius in meters."),
        "rest_length":number(0.01, 2., "Unloaded spring length."),
        "max_travel":number(0.001, 2., "Compression travel; at most rest_length."),
        "stiffness":number(100., 1e7, "Spring rate N/m."),
        "damping_compression":number(0., 1e6, "Damper N s/m while compressing."),
        "damping_relaxation":number(0., 1e6, "Damper N s/m while extending."),
        "max_force":number(1., 1e7, "Largest suspension force in N."),
        "inertia":number(0.001, 1e4, "Wheel inertia about the axle, kg m^2."),
        "steer":{"type":"boolean"},"drive":{"type":"boolean"},
        "brake":{"type":"boolean"},"handbrake":{"type":"boolean"},
        "brake_torque":number(0., 1e5, "Torque at full brake pedal, N m."),
        "handbrake_torque":number(0., 1e5, "Torque at full handbrake, N m."),
        "entity":{"type":"string","description":"Entity id that receives the wheel pose."}}});
    let bar = json!({"type":"object","additionalProperties":false,"properties":{
        "wheel_a":{"type":"integer","minimum":0,"maximum":MAX_WHEELS - 1},
        "wheel_b":{"type":"integer","minimum":0,"maximum":MAX_WHEELS - 1},
        "stiffness":number(0., 1e7, "Bar stiffness N/m.")}});
    let action = |doc: &str| json!({"type":"string","maxLength":256,"description":doc});
    let input = json!({"type":"object","additionalProperties":false,"properties":{
        "throttle":action("Pedal action (analog value or held)."),
        "brake":action("Pedal action."),
        "steer_left":action("Digital or analog (0..1) steer left."),
        "steer_right":action("Digital or analog (0..1) steer right."),
        "handbrake":action("Pedal action."),
        "shift_up":action("Pressed action requesting one gear up."),
        "shift_down":action("Pressed action requesting one gear down.")}});
    json!({"type":"object","additionalProperties":false,"properties":{
        "wheels":{"type":"array","minItems":2,"maxItems":MAX_WHEELS,"items":wheel},
        "tyre":tyre,"engine":engine,"gearbox":gearbox,"differential":differential,
        "steering":steering,
        "anti_roll":{"type":"array","maxItems":dim3::MAX_ANTI_ROLL_BARS,"items":bar},
        "suspension_cast":{"type":"string","enum":["ray","sphere"]},
        "forward":vector(3),
        "drag":number(0., 1e4, "Aerodynamic drag in N per (m/s)^2."),
        "downforce":number(0., 1e4, "Downforce in N per (m/s)^2."),
        "rolling_resistance":number(0., 0.5, "Rolling resistance coefficient."),
        "spawn_rolling":{"type":"boolean"},
        "input":input,
        "throttle":number(0., 1., "Direct throttle pedal."),
        "brake":number(0., 1., "Direct brake pedal."),
        "handbrake":number(0., 1., "Direct handbrake."),
        "steer":number(-1., 1., "Direct steering, positive turns right."),
        "shift_up":{"type":"integer","minimum":0,"description":"Increment to request one gear up."},
        "shift_down":{"type":"integer","minimum":0,"description":"Increment to request one gear down."}
    }})
}

/// Descriptor of `engine.Vehicle3D`.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub(crate) fn descriptors() -> Vec<crate::ComponentDescriptor> {
    vec![crate::ComponentDescriptor {
        name: "engine.Vehicle3D".into(),
        version: 1,
        schema: schema(),
        defaults: serde_json::to_value(Vehicle3D::default()).expect("finite defaults"),
        requires: vec!["Transform".into(), "engine.PhysicsBody3D".into()],
        entity_references: (0..MAX_WHEELS)
            .map(|i| format!("/wheels/{i}/entity"))
            .collect(),
        data_only: false,
    }]
}
