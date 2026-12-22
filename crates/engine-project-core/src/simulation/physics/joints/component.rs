//! Authored `engine.PhysicsJoint2D` and `engine.PhysicsJoint3D` data and their descriptors.
use bevy_ecs::prelude::*;
use engine_physics::MotorDesc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Most `axes` or `motors` entries of one joint.
#[doc(hidden)]
pub const MAX_AXES: usize = 6;

/// Kind of a physics joint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JointKind {
    /// Locks relative translation and orientation.
    #[default]
    Fixed,
    /// Hinge: around `axis` (3D) or Z (2D), with optional `limits` in radians.
    Revolute,
    /// Slider along `axis`, with optional `limits` in meters.
    Prismatic,
    /// Ball-and-socket (3D only) with optional `swing_limit` cone and `twist_limits`.
    Spherical,
    /// Spring-damper holding the anchors at `rest_length`.
    Spring,
    /// Keeps the anchor distance within `min_distance..=max_distance`.
    Distance,
    /// Keeps the anchor distance at most `max_distance`; slack is allowed.
    Rope,
    /// Per-axis free/locked/limited degrees of freedom in arbitrary joint frames.
    Generic,
}
/// Whether a joint axis is free, locked or limited.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AxisKind {
    /// Unrestricted.
    Free,
    /// Not allowed to move.
    #[default]
    Locked,
    /// Moves between `min` and `max`.
    Limited,
}
/// One non-default degree of freedom of a `generic` joint. Axes not listed are locked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AxisSetting {
    /// 3D: `lin_x`, `lin_y`, `lin_z`, `ang_x`, `ang_y`, `ang_z`; 2D: `lin_x`, `lin_y`, `ang`.
    pub axis: String,
    /// Free, locked or limited.
    pub mode: AxisKind,
    /// Lower limit of a limited axis.
    pub min: f32,
    /// Upper limit of a limited axis.
    pub max: f32,
}
impl Default for AxisSetting {
    fn default() -> Self {
        Self {
            axis: "lin_x".into(),
            mode: AxisKind::Free,
            min: 0.,
            max: 0.,
        }
    }
}
/// Motor on one joint axis (same axis names as [`AxisSetting`]). `max_force` is in N for
/// linear axes and N*m for angular ones; omitted means unlimited.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JointMotor {
    /// Driven axis.
    pub axis: String,
    /// Position the motor drives toward.
    pub target_position: f32,
    /// Velocity the motor drives toward.
    pub target_velocity: f32,
    /// Position gain.
    pub stiffness: f32,
    /// Velocity gain.
    pub damping: f32,
    /// Largest force or torque.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_force: Option<f32>,
    /// Use a force-based rather than acceleration-based motor.
    pub force_based: bool,
}
impl Default for JointMotor {
    fn default() -> Self {
        Self {
            axis: "lin_x".into(),
            target_position: 0.,
            target_velocity: 0.,
            stiffness: 0.,
            damping: 0.,
            max_force: None,
            force_based: false,
        }
    }
}
impl JointMotor {
    /// The engine-physics description of this motor.
    #[doc(hidden)]
    pub fn desc(&self) -> MotorDesc {
        MotorDesc {
            target_position: self.target_position,
            target_velocity: self.target_velocity,
            stiffness: self.stiffness,
            damping: self.damping,
            max_force: self.max_force.unwrap_or(f32::MAX),
            force_based: self.force_based,
        }
    }
}

/// Authored 3D joint. Anchors are body-local and not affected by `Transform` scale.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PhysicsJoint3D {
    /// Kind of joint.
    pub kind: JointKind,
    /// Entity id of the first body; omitted means the entity carrying this component.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_a: Option<String>,
    /// Entity id of the second body (required).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_b: Option<String>,
    /// Anchor on the first body.
    pub anchor_a: [f32; 3],
    /// Anchor on the second body.
    pub anchor_b: [f32; 3],
    /// Joint frame orientations (XYZW) for `generic` joints.
    pub rotation_a: [f32; 4],
    /// Joint frame orientation on the second body.
    pub rotation_b: [f32; 4],
    /// Hinge, slider or twist axis in both bodies' local frames.
    pub axis: [f32; 3],
    /// Hinge or slider limits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<[f32; 2]>,
    /// Spherical cone half-angle in radians.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swing_limit: Option<f32>,
    /// Spherical twist limits in radians.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub twist_limits: Option<[f32; 2]>,
    /// Spring rest length in meters.
    pub rest_length: f32,
    /// Spring stiffness in N/m.
    pub stiffness: f32,
    /// Spring damping in N*s/m.
    pub damping: f32,
    /// Distance joint minimum in meters.
    pub min_distance: f32,
    /// Distance or rope joint maximum in meters.
    pub max_distance: f32,
    /// Non-default degrees of freedom of a `generic` joint.
    pub axes: Vec<AxisSetting>,
    /// Motors on the joint axes.
    pub motors: Vec<JointMotor>,
    /// Constraint force magnitude (N) above which the joint breaks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub break_force: Option<f32>,
    /// Constraint torque magnitude (N*m) above which the joint breaks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub break_torque: Option<f32>,
    /// Whether the two connected bodies still collide.
    pub collide_connected: bool,
}
impl Default for PhysicsJoint3D {
    fn default() -> Self {
        Self {
            kind: JointKind::Fixed,
            body_a: None,
            body_b: None,
            anchor_a: [0.; 3],
            anchor_b: [0.; 3],
            rotation_a: [0., 0., 0., 1.],
            rotation_b: [0., 0., 0., 1.],
            axis: [1., 0., 0.],
            limits: None,
            swing_limit: None,
            twist_limits: None,
            rest_length: 1.,
            stiffness: 100.,
            damping: 1.,
            min_distance: 0.,
            max_distance: 1.,
            axes: vec![],
            motors: vec![],
            break_force: None,
            break_torque: None,
            collide_connected: false,
        }
    }
}
/// Authored 2D joint (rotation about Z). There is no spherical joint in 2D: use `revolute`.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PhysicsJoint2D {
    /// Kind of joint.
    pub kind: JointKind,
    /// Entity id of the first body; omitted means the entity carrying this component.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_a: Option<String>,
    /// Entity id of the second body (required).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_b: Option<String>,
    /// Anchor on the first body.
    pub anchor_a: [f32; 2],
    /// Anchor on the second body.
    pub anchor_b: [f32; 2],
    /// Joint frame angles (radians) for `generic` joints.
    pub rotation_a: f32,
    /// Joint frame angle on the second body.
    pub rotation_b: f32,
    /// Hinge or slider axis in both bodies' local frames.
    pub axis: [f32; 2],
    /// Hinge or slider limits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<[f32; 2]>,
    /// Spring rest length in meters.
    pub rest_length: f32,
    /// Spring stiffness in N/m.
    pub stiffness: f32,
    /// Spring damping in N*s/m.
    pub damping: f32,
    /// Distance joint minimum in meters.
    pub min_distance: f32,
    /// Distance or rope joint maximum in meters.
    pub max_distance: f32,
    /// Non-default degrees of freedom of a `generic` joint.
    pub axes: Vec<AxisSetting>,
    /// Motors on the joint axes.
    pub motors: Vec<JointMotor>,
    /// Constraint force magnitude (N) above which the joint breaks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub break_force: Option<f32>,
    /// Constraint torque magnitude (N*m) above which the joint breaks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub break_torque: Option<f32>,
    /// Whether the two connected bodies still collide.
    pub collide_connected: bool,
}
impl Default for PhysicsJoint2D {
    fn default() -> Self {
        Self {
            kind: JointKind::Fixed,
            body_a: None,
            body_b: None,
            anchor_a: [0.; 2],
            anchor_b: [0.; 2],
            rotation_a: 0.,
            rotation_b: 0.,
            axis: [1., 0.],
            limits: None,
            rest_length: 1.,
            stiffness: 100.,
            damping: 1.,
            min_distance: 0.,
            max_distance: 1.,
            axes: vec![],
            motors: vec![],
            break_force: None,
            break_torque: None,
            collide_connected: false,
        }
    }
}

fn vector(n: usize) -> Value {
    json!({"type":"array","items":{"type":"number"},"minItems":n,"maxItems":n})
}
fn number(min: Option<f64>, description: &str) -> Value {
    let mut value = json!({"type":"number","description":description});
    if let Some(min) = min {
        value["minimum"] = json!(min);
    }
    value
}
fn schema(n: usize) -> Value {
    let axes: &[&str] = if n == 2 {
        &["lin_x", "lin_y", "ang"]
    } else {
        &["lin_x", "lin_y", "lin_z", "ang_x", "ang_y", "ang_z"]
    };
    let kinds: Vec<&str> = if n == 2 {
        vec![
            "fixed",
            "revolute",
            "prismatic",
            "spring",
            "distance",
            "rope",
            "generic",
        ]
    } else {
        vec![
            "fixed",
            "revolute",
            "prismatic",
            "spherical",
            "spring",
            "distance",
            "rope",
            "generic",
        ]
    };
    let id = json!({"type":"string","minLength":1,"maxLength":256});
    let rotation = if n == 2 {
        json!({"type":"number"})
    } else {
        vector(4)
    };
    let axis_setting = json!({"type":"object","additionalProperties":false,"properties":{
        "axis":{"type":"string","enum":axes},
        "mode":{"type":"string","enum":["free","locked","limited"]},
        "min":{"type":"number"},"max":{"type":"number"}}});
    let motor = json!({"type":"object","additionalProperties":false,"properties":{
        "axis":{"type":"string","enum":axes},
        "target_position":{"type":"number"},"target_velocity":{"type":"number"},
        "stiffness":{"type":"number","minimum":0},"damping":{"type":"number","minimum":0},
        "max_force":{"type":"number","minimum":0},"force_based":{"type":"boolean"}}});
    let mut properties = json!({
        "kind":{"type":"string","enum":kinds},
        "body_a":{"type":"string","minLength":1,"maxLength":256,
            "description":"Entity id of the first body; omitted means this entity."},
        "body_b":id,
        "anchor_a":vector(n),"anchor_b":vector(n),
        "rotation_a":rotation,"rotation_b":rotation,
        "axis":vector(n),
        "limits":vector(2),
        "rest_length":number(Some(0.), "Spring rest length in meters."),
        "stiffness":number(Some(0.), "Spring stiffness in N/m."),
        "damping":number(Some(0.), "Spring damping in N*s/m."),
        "min_distance":number(Some(0.), "Distance joint minimum in meters."),
        "max_distance":number(Some(0.), "Distance or rope joint maximum in meters."),
        "axes":{"type":"array","maxItems":MAX_AXES,"items":axis_setting},
        "motors":{"type":"array","maxItems":MAX_AXES,"items":motor},
        "break_force":number(Some(0.), "Constraint force magnitude (N) above which the joint breaks."),
        "break_torque":number(Some(0.), "Constraint torque magnitude (N*m) above which the joint breaks."),
        "collide_connected":{"type":"boolean"}
    });
    if n == 3 {
        properties["swing_limit"] =
            number(Some(0.), "Spherical cone half-angle in radians, 0..=pi.");
        properties["twist_limits"] = vector(2);
    }
    json!({"type":"object","properties":properties,"additionalProperties":false})
}
/// Descriptors of both joint components.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub(crate) fn descriptors() -> Vec<crate::ComponentDescriptor> {
    let make = |name: &str, defaults: Value, n| crate::ComponentDescriptor {
        name: name.into(),
        version: 1,
        schema: schema(n),
        defaults,
        requires: vec![],
        entity_references: vec!["/body_a".into(), "/body_b".into()],
        data_only: false,
    };
    vec![
        make(
            "engine.PhysicsJoint2D",
            serde_json::to_value(PhysicsJoint2D::default()).expect("finite defaults"),
            2,
        ),
        make(
            "engine.PhysicsJoint3D",
            serde_json::to_value(PhysicsJoint3D::default()).expect("finite defaults"),
            3,
        ),
    ]
}
