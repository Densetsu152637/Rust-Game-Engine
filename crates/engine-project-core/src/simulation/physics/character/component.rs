//! Authored `engine.CharacterController2D` and `engine.CharacterController3D` data, their
//! engine-physics descriptions and the descriptors.
use crate::Result;
use crate::simulation::errors::{invalid, mapped};
use bevy_ecs::prelude::*;
use engine_physics::{dim2, dim3};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Ledge stepping settings (see `docs/physics-character.md#autostep`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AutostepSettings {
    /// Highest ledge in meters that is stepped over.
    pub max_height: f32,
    /// Free space in meters required beyond the ledge edge.
    pub min_width: f32,
    /// Whether dynamic bodies count as steps.
    pub include_dynamic_bodies: bool,
}
impl Default for AutostepSettings {
    fn default() -> Self {
        Self {
            max_height: 0.3,
            min_width: 0.1,
            include_dynamic_bodies: true,
        }
    }
}

/// Fields shared by both dimensions' settings, generated once per dimension below.
macro_rules! controller {
    ($component:ident, $n:literal, $dim:ident, $up:expr, $doc:literal) => {
        #[doc = $doc]
        #[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $component {
            /// World "up" direction (normalized on use).
            pub up: [f32; $n],
            /// Skin gap in meters kept between the character and what it touches.
            pub offset: f32,
            /// Slide along obstacles instead of stopping at the first hit.
            pub slide: bool,
            /// Steepest walkable slope in radians.
            pub max_slope_climb_angle: f32,
            /// Slopes steeper than this (radians) make a grounded character slide down.
            pub min_slope_slide_angle: f32,
            /// Automatic stepping over small obstacles.
            #[serde(skip_serializing_if = "Option::is_none")]
            pub autostep: Option<AutostepSettings>,
            /// Ground snapping distance in meters; 0 disables snapping.
            pub snap_to_ground: f32,
            /// Character mass in kg for pushing dynamic bodies; 0 disables pushing.
            pub push_mass: f32,
            /// Multiplier on world gravity along `up`; 0 gives a flying character.
            pub gravity_scale: f32,
            /// Desired velocity in m/s (world space), applied every physics step.
            pub desired_velocity: [f32; $n],
            /// Speed in m/s of a jump requested through `jump`.
            pub jump_speed: f32,
            /// Increment to request a jump; ignored unless the character is grounded.
            pub jump: u64,
            /// Smallest touchdown speed in m/s that emits `physics.character.landed`.
            pub landing_min_speed: f32,
        }
        impl Default for $component {
            fn default() -> Self {
                let base = $dim::CharacterDesc::default();
                Self {
                    up: $up,
                    offset: base.offset,
                    slide: base.slide,
                    max_slope_climb_angle: base.max_slope_climb_angle,
                    min_slope_slide_angle: base.min_slope_slide_angle,
                    autostep: None,
                    snap_to_ground: base.snap_to_ground.unwrap_or(0.),
                    push_mass: base.push_mass,
                    gravity_scale: base.gravity_scale,
                    desired_velocity: [0.; $n],
                    jump_speed: 5.,
                    jump: 0,
                    landing_min_speed: 1.,
                }
            }
        }
        impl $component {
            /// The engine-physics description of this controller.
            ///
            /// # Errors
            /// Returns `simulation.invalid` when a value is invalid.
            #[doc(hidden)]
            pub fn desc(&self) -> Result<$dim::CharacterDesc> {
                if !self.desired_velocity.iter().all(|v| v.is_finite())
                    || self.desired_velocity.iter().any(|v| v.abs() > 1e5)
                {
                    return Err(invalid("Character desired_velocity must be finite"));
                }
                if !(0. ..=1000.).contains(&self.jump_speed)
                    || !(0. ..=1000.).contains(&self.landing_min_speed)
                {
                    return Err(invalid(
                        "Character jump_speed and landing_min_speed must be 0..=1000",
                    ));
                }
                $dim::CharacterDesc {
                    up: self.up,
                    offset: self.offset,
                    slide: self.slide,
                    max_slope_climb_angle: self.max_slope_climb_angle,
                    min_slope_slide_angle: self.min_slope_slide_angle,
                    autostep: self.autostep.map(|a| $dim::Autostep {
                        max_height: a.max_height,
                        min_width: a.min_width,
                        include_dynamic_bodies: a.include_dynamic_bodies,
                    }),
                    snap_to_ground: (self.snap_to_ground > 0.).then_some(self.snap_to_ground),
                    push_mass: self.push_mass,
                    gravity_scale: self.gravity_scale,
                    ..Default::default()
                }
                .validate()
                .map_err(mapped)
            }
        }
    };
}
controller!(
    CharacterController2D,
    2,
    dim2,
    [0., 1.],
    "Authored 2D character controller. Requires a kinematic `engine.PhysicsBody2D`."
);
controller!(
    CharacterController3D,
    3,
    dim3,
    [0., 1., 0.],
    "Authored 3D character controller. Requires a kinematic `engine.PhysicsBody3D`."
);

/// Descriptors of both character controllers.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub(crate) fn descriptors() -> Vec<crate::ComponentDescriptor> {
    fn schema(n: usize) -> Value {
        let vector = json!({"type":"array","items":{"type":"number"},"minItems":n,"maxItems":n});
        json!({"type":"object","additionalProperties":false,"properties":{
            "up":vector,
            "offset":{"type":"number","minimum":0.0001,"maximum":1,
                "description":"Skin gap in meters kept around the character."},
            "slide":{"type":"boolean"},
            "max_slope_climb_angle":{"type":"number","minimum":0,"maximum":std::f32::consts::FRAC_PI_2,
                "description":"Steepest walkable slope, radians."},
            "min_slope_slide_angle":{"type":"number","minimum":0,"maximum":std::f32::consts::FRAC_PI_2,
                "description":"Slopes steeper than this make a grounded character slide, radians."},
            "autostep":{"type":"object","description":"Present enables ledge stepping.","additionalProperties":false,"properties":{
                "max_height":{"type":"number","minimum":0.000001,"maximum":10000},
                "min_width":{"type":"number","minimum":0,"maximum":100},
                "include_dynamic_bodies":{"type":"boolean"}}},
            "snap_to_ground":{"type":"number","minimum":0,"maximum":10,
                "description":"Ground snapping distance in meters; 0 disables."},
            "push_mass":{"type":"number","minimum":0,"maximum":1000000,
                "description":"Character mass in kg when pushing dynamic bodies; 0 disables pushing."},
            "gravity_scale":{"type":"number","minimum":0,"maximum":100},
            "desired_velocity":{"type":"array","items":{"type":"number"},"minItems":n,"maxItems":n,
                "description":"World-space velocity in m/s applied every physics step."},
            "jump_speed":{"type":"number","minimum":0,"maximum":1000},
            "jump":{"type":"integer","minimum":0,
                "description":"Increment to request a jump of jump_speed while grounded."},
            "landing_min_speed":{"type":"number","minimum":0,"maximum":1000,
                "description":"Smallest touchdown speed that emits physics.character.landed."}
        }})
    }
    let make = |name: &str, defaults: Value, n: usize, body: &str| crate::ComponentDescriptor {
        name: name.into(),
        version: 1,
        schema: schema(n),
        defaults,
        requires: vec!["Transform".into(), body.into()],
        entity_references: vec![],
        data_only: false,
    };
    vec![
        make(
            "engine.CharacterController2D",
            serde_json::to_value(CharacterController2D::default()).expect("finite defaults"),
            2,
            "engine.PhysicsBody2D",
        ),
        make(
            "engine.CharacterController3D",
            serde_json::to_value(CharacterController3D::default()).expect("finite defaults"),
            3,
            "engine.PhysicsBody3D",
        ),
    ]
}
