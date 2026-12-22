//! Authored joints (`engine.PhysicsJoint2D`, `engine.PhysicsJoint3D`): fixed, revolute,
//! prismatic, spherical (3D), spring, distance, rope and generic 6-DoF constraints between
//! two physics bodies, with limits, motors and break thresholds.
//!
//! The component lives on the entity that owns the first body (`body_a` omitted) or on a
//! standalone entity with explicit `body_a` and `body_b` entity references. `body_b` is
//! always required. Both references are descriptor `entity_references`, so prefab
//! instantiation remaps them. See `docs/physics-joints.md`.
mod api;
mod config;
mod desc;
mod feature;
mod sync;
mod world;

use super::Dimension;
use crate::simulation::invalid;
use bevy_ecs::prelude::*;
use glam::Vec3;
use std::collections::BTreeMap;
use sync::Live;

pub use api::{
    add_joint_2d, add_joint_3d, broken_joints, clear_joint_motor, joint_state, joint_status,
    remove_joint, set_joint_break_limits, set_joint_motor,
};
pub use engine_project_core::simulation::physics::joints::{
    AxisKind, AxisSetting, JointKind, JointMotor, PhysicsJoint2D, PhysicsJoint3D,
};

/// Lifecycle of an authored joint in the simulation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JointStatus {
    /// The constraint is live in engine-physics.
    Active,
    /// The joint exceeded a break threshold; edit the component to re-create it.
    Broken {
        /// Force measured when it broke.
        force: f32,
        /// Torque measured when it broke.
        torque: f32,
    },
    /// Not simulated: no synced bodies yet, a body was despawned, or the data is unsynced.
    Inactive,
}
/// A broken joint, from [`broken_joints`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrokenJoint {
    /// The entity carrying the joint.
    pub entity: Entity,
    /// The joint's world.
    pub dimension: Dimension,
    /// Force measured when it broke.
    pub force: f32,
    /// Torque measured when it broke.
    pub torque: f32,
}
/// Relative pose and load of a live joint in the joint frame of body one. 2D joints report
/// X/Y in `position`/`force` and the rotation/torque about Z in `angles.z`/`torque.z`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointReadout {
    /// The joint's world.
    pub dimension: Dimension,
    /// Relative position.
    pub position: Vec3,
    /// Relative angles in radians.
    pub angles: Vec3,
    /// Force on the joint.
    pub force: Vec3,
    /// Torque on the joint.
    pub torque: Vec3,
}

fn bad(message: &str) -> crate::Error {
    invalid(format!("Joint {message}"))
}

pub(super) struct Joints {
    two: BTreeMap<Entity, Live<PhysicsJoint2D>>,
    three: BTreeMap<Entity, Live<PhysicsJoint3D>>,
}
impl Joints {
    pub(super) fn new() -> Self {
        Self {
            two: BTreeMap::new(),
            three: BTreeMap::new(),
        }
    }
}
