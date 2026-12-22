//! Applies the commands queued by the native API to a rig.
use super::api::Command;
use super::rig::{Fade, Hit, Rig};
use super::{RagdollMode, Worlds};
use crate::Result;
use crate::simulation::mapped;
use bevy_ecs::prelude::*;
use glam::{Quat, Vec3};

/// Applies this sync's queued API commands for `entity` to its rig.
pub(super) fn apply_commands(
    rig: &mut Rig,
    worlds: &mut Worlds,
    entity: Entity,
    commands: &[Command],
) -> Result<()> {
    for command in commands {
        match command {
            Command::CancelFade { entity: e } if *e == entity => {
                rig.fade = None;
            }
            Command::BlendOut { entity: e, seconds } if *e == entity => {
                if rig.active != RagdollMode::Animated {
                    rig.fade = Some(Fade {
                        elapsed: 0.,
                        total: *seconds,
                        explicit: true,
                    });
                }
            }
            Command::Impulse {
                entity: e,
                bone,
                impulse,
                point,
                reaction,
            } if *e == entity => {
                if rig.active == RagdollMode::Animated {
                    continue;
                }
                apply_impulse(worlds, rig, *bone, *impulse, *point)?;
                if let Some(r) = reaction {
                    rig.hit = Some(Hit {
                        scale: r.strength_scale,
                        recover: r.recover_seconds,
                        elapsed: 0.,
                    });
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn apply_impulse(
    worlds: &mut Worlds,
    rig: &mut Rig,
    bone: Entity,
    impulse: Vec3,
    point: Option<Vec3>,
) -> Result<()> {
    let Some(i) = rig.entities.iter().position(|e| *e == bone) else {
        return Ok(());
    };
    let id = bone.to_bits();
    let Some(pose) = worlds.three.pose(id) else {
        return Ok(());
    };
    if rig.structure.pin_root && rig.bones[i].layout.parent.is_none() {
        return Ok(());
    }
    worlds
        .three
        .apply_impulse(id, impulse.to_array())
        .map_err(mapped)?;
    if let Some(point) = point {
        let center = Vec3::from(pose.position)
            + Quat::from_array(pose.rotation) * rig.bones[i].layout.center;
        let torque = (point - center).cross(impulse);
        worlds
            .three
            .apply_angular_impulse(id, torque.to_array())
            .map_err(mapped)?;
    }
    rig.slow = 0.;
    rig.settled = false;
    Ok(())
}
