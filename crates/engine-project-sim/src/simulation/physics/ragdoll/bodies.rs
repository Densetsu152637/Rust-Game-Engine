//! The bone bodies and joints in the physics world: building, removing, and driving them
//! toward the animation pose.
use super::build;
use super::rig::{Drive, Rig};
use super::{Ragdoll, RagdollMode, Resolved, Worlds, joint_id};
use crate::Result;
use crate::simulation::mapped;
use dim3::Dof;
use engine_physics::{BodyKind, JointOptions, MotorDesc, dim3};
use glam::{Quat, Vec3};

/// Least solver passes over a dynamic ragdoll's joints in every physics step, whatever
/// `solver_iterations` the project uses. A spine turns easily about its own axis but carries
/// the heavy arms and head, so with one pass per iteration (Rapier's default) the solver moves
/// the violation from joint to joint instead of removing it, and a loaded twist limit rests
/// past its bound. Measured over 320 limp falls at 16 iterations: 16 passes leave 21 falls up
/// to 0.66 rad past the limit, 64 passes leave none.
const PASSES_PER_STEP: usize = 64;

/// Live state of one bone body, kept when the bodies are rebuilt in place.
#[derive(Clone, Copy)]
pub(super) struct BodyState {
    position: [f32; 3],
    rotation: [f32; 4],
    velocity: [f32; 3],
    angular: [f32; 3],
}

fn arc_y(direction: Vec3) -> Quat {
    Quat::from_rotation_arc(Vec3::Y, direction).normalize()
}

impl Rig {
    pub(super) fn remove_bodies(&mut self, worlds: &mut Worlds) {
        for bone in &self.bones {
            // Removing a body removes its joints.
            worlds.three.remove(bone.entity.to_bits());
        }
        self.built = None;
        self.motors = false;
    }
    /// The live state of every bone body, if all of them exist.
    pub(super) fn capture(&self, worlds: &Worlds) -> Option<Vec<BodyState>> {
        self.bones
            .iter()
            .map(|bone| {
                let id = bone.entity.to_bits();
                let pose = worlds.three.pose(id)?;
                let velocity = worlds.three.velocity(id)?;
                Some(BodyState {
                    position: pose.position,
                    rotation: pose.rotation,
                    velocity: velocity.linear,
                    angular: velocity.angular,
                })
            })
            .collect()
    }
    /// Creates the bone bodies and their joints. `keep` rebuilds them where they are, with
    /// their velocities (a settings change); otherwise they start at the animation pose, with
    /// the animation velocity when `inherit` is set. If the body table has no room for every
    /// bone nothing is built and `built` stays `None`.
    pub(super) fn build_bodies(
        &mut self,
        worlds: &mut Worlds,
        settings: &Resolved,
        config: &Ragdoll,
        inherit: bool,
        keep: Option<Vec<BodyState>>,
    ) -> Result<()> {
        let dynamic = self.active != RagdollMode::Animated;
        let inherit = inherit && dynamic && self.built == Some(false) && config.inherit_velocity;
        self.remove_bodies(worlds);
        self.drives = (0..self.bones.len()).map(|_| None).collect();
        // The poses of the bodies just removed must not be blended into the new ones on a
        // frame that runs no step.
        self.previous.clear();
        if worlds.three.len() + self.bones.len() > worlds.three.capacity() {
            return Ok(());
        }
        for i in 0..self.bones.len() {
            let bone = &self.bones[i];
            let layout = &bone.layout;
            let pinned = config.pin_root && layout.parent.is_none();
            let (position, rotation) = self.anim_body(i);
            let (position, rotation, velocity, angular) = match keep.as_ref().map(|k| k[i]) {
                Some(state) => (
                    Vec3::from(state.position),
                    Quat::from_array(state.rotation),
                    Vec3::from(state.velocity),
                    Vec3::from(state.angular),
                ),
                None if inherit && !pinned => (
                    position,
                    rotation,
                    bone.anim_velocity.0,
                    bone.anim_velocity.1,
                ),
                None => (position, rotation, Vec3::ZERO, Vec3::ZERO),
            };
            let desc = dim3::BodyDesc {
                kind: if dynamic && !pinned {
                    BodyKind::Dynamic
                } else {
                    BodyKind::Kinematic
                },
                position: position.to_array(),
                rotation: rotation.to_array(),
                velocity: velocity.to_array(),
                angular_velocity: angular.to_array(),
                ccd: false,
            };
            // The bones keep the authored (or default) collision groups, so they collide with
            // whatever the layer matrix says they collide with.
            let material = settings.material(&crate::simulation::BodyMaterial {
                density: layout.density,
                friction: config.friction,
                restitution: config.restitution,
                layer_name: config.layer_name.clone(),
                ..Default::default()
            })?;
            let shape = dim3::Shape::Compound {
                parts: vec![dim3::CompoundPart {
                    position: layout.center.to_array(),
                    rotation: arc_y(layout.direction).to_array(),
                    shape: layout.shape.clone(),
                }],
            };
            let id = bone.entity.to_bits();
            worlds
                .three
                .insert(id, desc, shape, material)
                .map_err(mapped)?;
            if !config.self_collision {
                // Bones of one ragdoll never touch each other, whatever their layers say.
                worlds
                    .three
                    .set_contact_exclusion(id, self.group)
                    .map_err(mapped)?;
            }
        }
        if dynamic {
            for bone in &self.bones {
                let (Some(parent), Some(desc)) = (bone.layout.parent, bone.layout.joint) else {
                    continue;
                };
                worlds
                    .three
                    .insert_joint_with(
                        joint_id(bone.entity),
                        self.bones[parent].entity.to_bits(),
                        bone.entity.to_bits(),
                        desc,
                        JointOptions::default(),
                    )
                    .map_err(mapped)?;
            }
        }
        self.built = Some(dynamic);
        Ok(())
    }
    /// Gives the dynamic bones the solver passes their joint limits need, on top of the one
    /// pass per iteration of the project's `solver_iterations` (which can change live).
    pub(super) fn set_solver_passes(&self, worlds: &mut Worlds) -> Result<()> {
        let iterations = worlds.three.solver_iterations().max(1);
        let extra = PASSES_PER_STEP.div_ceil(iterations) - 1;
        for bone in &self.bones {
            let id = bone.entity.to_bits();
            if worlds.three.extra_solver_passes(id) != Some(extra) {
                worlds
                    .three
                    .set_extra_solver_passes(id, extra)
                    .map_err(mapped)?;
            }
        }
        Ok(())
    }
    /// Plans the motion of the kinematic bodies (every bone when animated, the pinned root
    /// otherwise) over the coming frame; `apply_drives` spreads it over the steps.
    pub(super) fn follow_animation(&mut self, worlds: &Worlds, config: &Ragdoll) {
        let dynamic = self.active != RagdollMode::Animated;
        for i in 0..self.bones.len() {
            let bone = &self.bones[i];
            if dynamic && !(config.pin_root && bone.layout.parent.is_none()) {
                self.drives[i] = None;
                continue;
            }
            let Some(now) = worlds.three.pose(bone.entity.to_bits()) else {
                continue;
            };
            self.drives[i] = Some(Drive {
                start: (Vec3::from(now.position), Quat::from_array(now.rotation)),
                target: self.anim_body(i),
            });
        }
    }
    /// Moves the kinematic bodies `progress` (0..=1) of the way along their frame motion.
    pub(super) fn apply_drives(&self, worlds: &mut Worlds, progress: f32) -> Result<()> {
        for (bone, drive) in self.bones.iter().zip(&self.drives) {
            let Some(drive) = drive else {
                continue;
            };
            let (position, rotation) = if progress >= 1. {
                drive.target
            } else {
                (
                    drive.start.0.lerp(drive.target.0, progress),
                    drive.start.1.slerp(drive.target.1, progress),
                )
            };
            worlds
                .three
                .set_kinematic_target(
                    bone.entity.to_bits(),
                    position.to_array(),
                    rotation.to_array(),
                )
                .map_err(mapped)?;
        }
        Ok(())
    }
    /// Drives the joint motors toward the animation pose (powered mode) or releases them.
    /// Gains scale with the rest-pose inertia of the bone and everything below it, so a joint
    /// holds its subtree with the same stiffness whatever the bone sizes.
    pub(super) fn set_motors(&mut self, worlds: &mut Worlds, config: &Ragdoll) -> Result<()> {
        let scale = config.strength * self.hit_scale();
        let drive = self.active == RagdollMode::Powered && scale > 0.;
        if !drive && !self.motors {
            return Ok(());
        }
        for (i, bone) in self.bones.iter().enumerate() {
            let Some(parent) = bone.layout.parent else {
                continue;
            };
            let id = joint_id(bone.entity);
            let strength = scale * config.bones[i].strength;
            if !drive || strength <= 0. {
                for dof in [Dof::AngX, Dof::AngY, Dof::AngZ] {
                    if worlds.three.joint_motor(id, dof).is_some() {
                        worlds.three.clear_joint_motor(id, dof).map_err(mapped)?;
                    }
                }
                continue;
            }
            let relative = self.anim_body(parent).1.inverse() * self.anim_body(i).1;
            for (dof, target) in build::motor_targets(&bone.layout, relative) {
                let motor = MotorDesc {
                    target_position: target,
                    stiffness: config.motor_stiffness * strength * self.inertia[i],
                    damping: config.motor_damping * strength * self.inertia[i],
                    force_based: true,
                    ..MotorDesc::default()
                };
                worlds
                    .three
                    .set_joint_motor(id, dof, motor)
                    .map_err(mapped)?;
            }
        }
        self.motors = drive;
        Ok(())
    }
}
