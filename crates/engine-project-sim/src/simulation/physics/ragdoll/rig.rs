//! The live state of one ragdoll and the poses read from it: creation from the rest pose, the
//! animation pose, and the physics pose of the bone bodies.
use super::build::{self, Layout, Rest};
use super::hierarchy::{bone_parents, compose, order_of, parent_world, transform_pose};
use super::{Ragdoll, RagdollMode, Worlds};
use crate::Result;
use crate::simulation::invalid;
use bevy_ecs::prelude::*;
use glam::{Quat, Vec3};

pub(super) struct Bone {
    pub(super) entity: Entity,
    pub(super) layout: Layout,
    /// Pose below the parent as the animation (or the user) wrote it.
    pub(super) anim_local: (Vec3, Quat),
    /// The `Transform` this feature wrote last; a different value is a new animation pose.
    pub(super) written: Option<([f32; 3], [f32; 4])>,
    anim_world: (Vec3, Quat),
    pub(super) anim_velocity: (Vec3, Vec3),
    seen: bool,
}

pub(super) struct Fade {
    pub(super) elapsed: f32,
    pub(super) total: f32,
    pub(super) explicit: bool,
}

pub(super) struct Hit {
    pub(super) scale: f32,
    pub(super) recover: f32,
    pub(super) elapsed: f32,
}

/// A kinematic bone body moving from where it stood at the start of the frame to its target.
pub(super) struct Drive {
    pub(super) start: (Vec3, Quat),
    pub(super) target: (Vec3, Quat),
}

pub(super) struct Rig {
    pub(super) structure: Ragdoll,
    /// Contact exclusion group of the bones when `self_collision` is off: the owner entity.
    pub(super) group: u64,
    pub(super) entities: Vec<Entity>,
    pub(super) rest_local: Vec<(Vec3, Quat)>,
    pub(super) bones: Vec<Bone>,
    /// Bone indices, parents first.
    pub(super) order: Vec<usize>,
    pub(super) active: RagdollMode,
    /// `Some(dynamic)` once bodies exist.
    pub(super) built: Option<bool>,
    pub(super) motors: bool,
    /// Rest-pose moment of inertia (kg m^2) of each bone's subtree about its joint.
    pub(super) inertia: Vec<f32>,
    pub(super) fade: Option<Fade>,
    pub(super) hit: Option<Hit>,
    pub(super) slow: f32,
    pub(super) settled: bool,
    /// Bone world poses (physics, rotated by the bone offset) before the latest step.
    pub(super) previous: Vec<(Vec3, Quat)>,
    /// Kinematic bodies' motion over the frame, by bone index.
    pub(super) drives: Vec<Option<Drive>>,
}

impl Rig {
    /// Weight of the physics pose in the written bone pose.
    pub(super) fn weight(&self, config: &Ragdoll) -> f32 {
        let fade = self.fade.as_ref().map_or(1., |f| {
            if f.elapsed >= f.total {
                0.
            } else {
                (1. - f.elapsed / f.total).clamp(0., 1.)
            }
        });
        config.blend * fade
    }
    pub(super) fn hit_scale(&self) -> f32 {
        self.hit.as_ref().map_or(1., |h| {
            h.scale + (1. - h.scale) * (h.elapsed / h.recover).clamp(0., 1.)
        })
    }
    #[allow(clippy::expect_used)] // Invariant: `order` is parents first and covers every bone.
    pub(super) fn create(
        world: &World,
        group: u64,
        config: &Ragdoll,
        entities: Vec<Entity>,
        previous_rest: Option<Vec<(Vec3, Quat)>>,
    ) -> Result<Self> {
        let parents = bone_parents(world, &entities)?;
        let order = order_of(&parents);
        let rest_local = match previous_rest {
            Some(rest) if rest.len() == entities.len() => rest,
            _ => entities
                .iter()
                .map(|e| transform_pose(world, *e))
                .collect::<Result<_>>()?,
        };
        let mut rest: Vec<Option<Rest>> = (0..entities.len()).map(|_| None).collect();
        for &i in &order {
            let base = match parents[i] {
                Some(p) => {
                    let parent = rest[p].as_ref().expect("parents come first");
                    (parent.position, parent.rotation)
                }
                None => parent_world(world, entities[i])?,
            };
            let (position, rotation) = compose(base, rest_local[i]);
            rest[i] = Some(Rest {
                parent: parents[i],
                position,
                rotation,
            });
        }
        let rest: Vec<Rest> = rest.into_iter().flatten().collect();
        let layouts = build::layouts(config, &rest, &order)?;
        let layouts: Vec<Layout> = layouts
            .into_iter()
            .map(|l| l.expect("every bone has a layout"))
            .collect();
        let inertia = (0..entities.len())
            .map(|root| {
                (0..entities.len())
                    .filter(|&j| {
                        let mut at = Some(j);
                        while let Some(k) = at {
                            if k == root {
                                return true;
                            }
                            at = parents[k];
                        }
                        false
                    })
                    .map(|j| {
                        let l = &layouts[j];
                        let center = rest[j].position + l.center;
                        l.mass
                            * ((center - rest[root].position).length_squared()
                                + l.length * l.length / 12.)
                    })
                    .sum::<f32>()
                    .max(1e-6)
            })
            .collect();
        let bones = layouts
            .into_iter()
            .enumerate()
            .map(|(i, layout)| Bone {
                entity: entities[i],
                layout,
                anim_local: rest_local[i],
                written: None,
                anim_world: (rest[i].position, rest[i].rotation),
                anim_velocity: (Vec3::ZERO, Vec3::ZERO),
                seen: false,
            })
            .collect();
        let count = entities.len();
        Ok(Self {
            structure: config.structure(),
            group,
            entities,
            rest_local,
            bones,
            order,
            active: config.mode,
            built: None,
            motors: false,
            inertia,
            fade: None,
            hit: None,
            slow: 0.,
            settled: false,
            previous: vec![],
            drives: (0..count).map(|_| None).collect(),
        })
    }
    /// Reads the animation pose (any `Transform` this feature did not write) and derives the
    /// world poses and, over `dt` seconds, the animation velocities.
    pub(super) fn refresh_animation(&mut self, world: &World, dt: f32) -> Result<()> {
        for &i in &self.order {
            let entity = self.bones[i].entity;
            let (position, rotation) = transform_pose(world, entity)?;
            let t = world
                .get::<crate::Transform>(entity)
                .ok_or_else(|| invalid("Ragdoll bone lost its Transform"))?;
            let current = (t.position, t.rotation);
            if self.bones[i].written != Some(current) {
                self.bones[i].anim_local = (position, rotation);
            }
            let base = match self.bones[i].layout.parent {
                Some(p) => self.bones[p].anim_world,
                None => parent_world(world, entity)?,
            };
            let bone = &mut self.bones[i];
            let pose = compose(base, bone.anim_local);
            if dt > 0. && bone.seen {
                bone.anim_velocity = (
                    (pose.0 - bone.anim_world.0) / dt,
                    build::angular_velocity(bone.anim_world.1, pose.1, dt),
                );
            }
            bone.anim_world = pose;
            bone.seen = true;
        }
        Ok(())
    }
    /// Body pose that places a bone at its animation pose.
    pub(super) fn anim_body(&self, i: usize) -> (Vec3, Quat) {
        let bone = &self.bones[i];
        (
            bone.anim_world.0,
            (bone.anim_world.1 * bone.layout.offset.inverse()).normalize(),
        )
    }
    /// World pose of every bone as the bodies hold it now.
    pub(super) fn bone_poses(&self, worlds: &Worlds) -> Result<Vec<(Vec3, Quat)>> {
        self.bones
            .iter()
            .map(|bone| {
                let pose = worlds
                    .three
                    .pose(bone.entity.to_bits())
                    .ok_or_else(|| invalid("Ragdoll body missing"))?;
                let rotation = (Quat::from_array(pose.rotation) * bone.layout.offset).normalize();
                Ok((Vec3::from(pose.position), rotation))
            })
            .collect()
    }
    /// Pose of every bone below its parent for the given world poses.
    pub(super) fn locals(&self, world: &World, phys: &[(Vec3, Quat)]) -> Result<Vec<(Vec3, Quat)>> {
        let mut locals = vec![(Vec3::ZERO, Quat::IDENTITY); self.bones.len()];
        for &i in &self.order {
            let bone = &self.bones[i];
            let (position, rotation) = match bone.layout.parent {
                Some(p) => phys[p],
                None => parent_world(world, bone.entity)?,
            };
            locals[i] = (
                rotation.inverse() * (phys[i].0 - position),
                (rotation.inverse() * phys[i].1).normalize(),
            );
        }
        Ok(locals)
    }
}
