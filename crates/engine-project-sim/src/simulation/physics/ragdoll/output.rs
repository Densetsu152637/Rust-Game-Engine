//! What a step or frame produces from a rig: the blended bone `Transform`s and the status.
use super::build;
use super::rig::Rig;
use super::{BoneReadout, Ragdoll, RagdollMode, RagdollStatus, Worlds};
use crate::Result;
use crate::simulation::invalid;
use bevy_ecs::prelude::*;
use glam::Vec3;

pub(super) struct Outcome {
    pub(super) status: RagdollStatus,
    pub(super) settled: bool,
    pub(super) faded: bool,
}

/// Writes the bone `Transform`s: the physics pose (blended between the previous and the
/// latest step by `alpha`) mixed with the animation pose by the ragdoll weight. Runs every
/// frame, because the animation service rewrites the bones every frame.
pub(super) fn write_pose(
    rig: &mut Rig,
    worlds: &Worlds,
    world: &mut World,
    config: &Ragdoll,
    alpha: f32,
) -> Result<()> {
    let mut phys = rig.bone_poses(worlds)?;
    if rig.previous.len() == phys.len() {
        for (now, before) in phys.iter_mut().zip(&rig.previous) {
            *now = (
                before.0.lerp(now.0, alpha),
                before.1.slerp(now.1, alpha).normalize(),
            );
        }
    }
    let locals = rig.locals(world, &phys)?;
    let weight = rig.weight(config);
    for i in rig.order.clone() {
        let bone = &rig.bones[i];
        let (position, rotation) = if weight <= 0. {
            bone.anim_local
        } else if weight >= 1. {
            locals[i]
        } else {
            (
                bone.anim_local.0.lerp(locals[i].0, weight),
                bone.anim_local.1.slerp(locals[i].1, weight).normalize(),
            )
        };
        let mut transform = world
            .get_mut::<crate::Transform>(bone.entity)
            .ok_or_else(|| invalid("Ragdoll bone lost its Transform"))?;
        transform.position = position.to_array();
        transform.rotation = rotation.to_array();
        let written = (transform.position, transform.rotation);
        rig.bones[i].written = Some(written);
    }
    Ok(())
}

/// Advances fades and hits, detects settling, and reads the bones back for the status.
pub(super) fn finish(
    rig: &mut Rig,
    worlds: &Worlds,
    world: &World,
    config: &Ragdoll,
    tick: f32,
) -> Result<Outcome> {
    let dynamic = rig.active != RagdollMode::Animated;
    let mut status = RagdollStatus {
        active: true,
        inactive_reason: None,
        mode: rig.active,
        blend: 0.,
        fading: rig.fade.is_some(),
        settled: rig.settled,
        pose_error: 0.,
        hit_scale: rig.hit_scale(),
        bones: vec![],
    };
    let mut readouts = vec![];
    let phys = rig.bone_poses(worlds)?;
    for (bone, pose) in rig.bones.iter().zip(&phys) {
        let id = bone.entity.to_bits();
        let velocity = worlds
            .three
            .velocity(id)
            .ok_or_else(|| invalid("Ragdoll body missing"))?;
        readouts.push(BoneReadout {
            entity: bone.entity,
            position: pose.0,
            rotation: pose.1,
            linear_velocity: Vec3::from(velocity.linear),
            angular_velocity: Vec3::from(velocity.angular),
            dynamic: dynamic && !(config.pin_root && bone.layout.parent.is_none()),
            pose_error: 0.,
        });
    }
    let mut faded = false;
    if dynamic {
        if let Some(fade) = &mut rig.fade {
            fade.elapsed += tick;
            faded = fade.elapsed >= fade.total;
        }
        status.blend = if faded { 0. } else { rig.weight(config) };
        let locals = rig.locals(world, &phys)?;
        let mut errors = vec![];
        for i in rig.order.clone() {
            if rig.bones[i].layout.parent.is_some() {
                let error = build::angle_between(locals[i].1, rig.bones[i].anim_local.1);
                readouts[i].pose_error = error;
                errors.push(error);
            }
        }
        if !errors.is_empty() {
            status.pose_error = errors.iter().sum::<f32>() / errors.len() as f32;
        }
        if let Some(hit) = &mut rig.hit {
            hit.elapsed += tick;
            if hit.elapsed >= hit.recover {
                rig.hit = None;
            }
        }
    }
    let mut newly_settled = false;
    if dynamic {
        let slow = readouts.iter().filter(|b| b.dynamic).all(|b| {
            b.linear_velocity.length() < config.settle_speed
                && b.angular_velocity.length() < 3. * config.settle_speed
        });
        if slow {
            rig.slow += tick;
            if rig.slow >= config.settle_seconds && !rig.settled {
                rig.settled = true;
                newly_settled = true;
            }
        } else {
            rig.slow = 0.;
            rig.settled = false;
        }
    }
    status.settled = rig.settled;
    status.bones = readouts;
    Ok(Outcome {
        status,
        settled: newly_settled,
        faded,
    })
}
