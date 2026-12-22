//! Skeleton ragdolls (`engine.Ragdoll`): one dynamic body per bone, joints to the parent bone,
//! and three modes. `animated` keeps the bones kinematic on the animation pose, `ragdoll` is
//! limp, and `powered` drives the joint motors toward the animation pose. The physics pose is
//! blended with the animation pose into the bone `Transform`s after the physics step.
//!
//! The bone entities keep animation as their pose writer: the animation service writes the
//! pose first, this feature reads it (a `Transform` it did not write itself is the animation
//! pose) and then writes the blended result, so no `engine.PhysicsBody*` goes on bones. The
//! blended pose is rewritten on **every** frame (`after_frame`), including frames that run no
//! physics step, because the animation service rewrites the bones every frame; with
//! `interpolation` on it is blended between the previous and the latest step. See
//! `docs/physics-ragdoll.md`.
use super::{Context, Feature, Frame, Interpolation, Resolved, Worlds, emit};
use crate::Result;
use crate::simulation::invalid;
use bevy_ecs::prelude::*;
use engine_physics::CollisionLayers;
use engine_project_core::simulation::physics::ragdoll::component;
use serde_json::json;
use std::collections::BTreeMap;

mod api;
mod bodies;
mod build;
mod commands;
mod hierarchy;
mod output;
mod rig;

pub use api::{
    BoneReadout, HitReaction, RagdollStatus, add_ragdoll, ragdoll_blend_out, ragdoll_bone_impulse,
    ragdoll_bone_state, ragdoll_from_hierarchy, ragdoll_hit, ragdoll_joint_state,
    ragdoll_set_blend, ragdoll_set_mode, ragdoll_set_strength, ragdoll_status,
};
pub use engine_project_core::simulation::physics::ragdoll::{
    BoneJoint, BoneShape, MAX_BONES, Ragdoll, RagdollBone, RagdollMode,
};

use api::{Command, Hub};
use commands::apply_commands;
use hierarchy::{Resolution, bone_parents, resolve};
use output::{finish, write_pose};
use rig::{Fade, Rig};

/// Joint IDs live in their own namespace; this keeps them apart from authored joints, which
/// use entity bits.
fn joint_id(bone: Entity) -> u64 {
    bone.to_bits() ^ (1 << 63)
}

/// What one sync shares between all ragdolls.
struct SyncPass<'a> {
    settings: &'a Resolved,
    world: &'a World,
    hub: &'a Hub,
    /// Seconds the animation advanced since the previous sample.
    dt: f32,
    commands: &'a [Command],
    /// Collision layers or materials changed, so the bodies need the new groups.
    regroup: bool,
}

/// The ragdoll feature: rigs by owning entity, plus events waiting for `after_step`.
pub(super) struct Ragdolls {
    rigs: BTreeMap<Entity, Rig>,
    pending: Vec<(Entity, &'static str, serde_json::Value)>,
    /// Seconds simulated during the current tick.
    tick: f32,
    /// Layers and materials the bodies were last built with; a change rebuilds them.
    groups: Option<(CollisionLayers, BTreeMap<String, engine_physics::Material>)>,
}
impl Ragdolls {
    pub(super) fn new() -> Self {
        Self {
            rigs: BTreeMap::new(),
            pending: vec![],
            tick: 0.,
            groups: None,
        }
    }
    fn destroy(&mut self, worlds: &mut Worlds, entity: Entity) {
        if let Some(mut rig) = self.rigs.remove(&entity) {
            rig.remove_bodies(worlds);
        }
    }
    fn change_mode(&mut self, entity: Entity, to: RagdollMode) {
        let Some(rig) = self.rigs.get_mut(&entity) else {
            return;
        };
        let from = std::mem::replace(&mut rig.active, to);
        rig.fade = None;
        rig.slow = 0.;
        rig.settled = false;
        self.pending.push((
            entity,
            "mode_changed",
            json!({"from":from.as_str(),"to":to.as_str()}),
        ));
    }
    /// Mode transitions. A fade started by the config (blend_out_seconds) is dropped when
    /// the authored mode leaves `animated` again.
    fn request_mode(&mut self, entity: Entity, config: &Ragdoll) {
        let Some(rig) = self.rigs.get_mut(&entity) else {
            return;
        };
        let want = config.mode;
        if want != RagdollMode::Animated && rig.fade.as_ref().is_some_and(|f| !f.explicit) {
            rig.fade = None;
        }
        let animated_request = want == RagdollMode::Animated;
        if rig.fade.is_none() && want != rig.active {
            if animated_request && config.blend_out_seconds > 0. {
                rig.fade = Some(Fade {
                    elapsed: 0.,
                    total: config.blend_out_seconds,
                    explicit: false,
                });
            } else {
                self.change_mode(entity, want);
            }
        }
    }
    #[allow(clippy::expect_used)] // Invariant: the rig was found or inserted just above.
    fn sync_one(
        &mut self,
        worlds: &mut Worlds,
        pass: &SyncPass<'_>,
        entity: Entity,
        config: &Ragdoll,
    ) -> Result<()> {
        let &SyncPass {
            settings,
            world,
            hub,
            dt,
            commands,
            regroup,
        } = pass;
        let bones = match resolve(world, config)? {
            Resolution::Inactive(reason) => {
                self.destroy(worlds, entity);
                hub.lock().status.insert(
                    entity,
                    RagdollStatus {
                        inactive_reason: Some(reason),
                        ..RagdollStatus::default()
                    },
                );
                return Ok(());
            }
            Resolution::Bones(bones) => bones,
        };
        let stale = self
            .rigs
            .get(&entity)
            .is_none_or(|r| r.entities != bones || r.structure != config.structure());
        if stale {
            let previous = self
                .rigs
                .get(&entity)
                .filter(|r| r.entities == bones)
                .map(|r| r.rest_local.clone());
            self.destroy(worlds, entity);
            self.rigs.insert(
                entity,
                Rig::create(world, entity.to_bits(), config, bones, previous)?,
            );
        }
        let rig = self.rigs.get_mut(&entity).expect("rig exists");
        rig.refresh_animation(world, dt)?;
        apply_commands(rig, worlds, entity, commands)?;
        self.request_mode(entity, config);
        let rig = self.rigs.get_mut(&entity).expect("rig exists");
        let dynamic = rig.active != RagdollMode::Animated;
        if rig.built != Some(dynamic) {
            let from_animated = rig.built == Some(false);
            rig.build_bodies(worlds, settings, config, from_animated, None)?;
        } else if regroup {
            // Layers or materials changed: the bodies take the new groups where they are.
            let keep = rig.capture(worlds);
            rig.build_bodies(worlds, settings, config, false, keep)?;
        }
        if rig.built.is_none() {
            // Not enough room in the body table for every bone: wait, and say why.
            if worlds.starved.insert(entity) {
                worlds.starved_new += 1;
            }
            hub.lock().status.insert(
                entity,
                RagdollStatus {
                    inactive_reason: Some("physics body capacity exceeded".into()),
                    ..RagdollStatus::default()
                },
            );
            return Ok(());
        }
        worlds.starved.remove(&entity);
        rig.follow_animation(worlds, config);
        if dynamic {
            rig.set_solver_passes(worlds)?;
        }
        rig.set_motors(worlds, config)?;
        let mut status = hub.lock();
        let entry = status.status.entry(entity).or_default();
        entry.active = true;
        entry.inactive_reason = None;
        entry.mode = rig.active;
        Ok(())
    }
}
impl Feature for Ragdolls {
    fn name(&self) -> &'static str {
        "ragdoll"
    }
    fn register_components(&self, app: &mut engine_core::EngineApp) -> Result<()> {
        crate::register_component::<Ragdoll>(app, "engine.Ragdoll", 1)?;
        app.world_mut().insert_resource(Hub::default());
        Ok(())
    }
    fn validate(&self, world: &World, _settings: &Resolved) -> Result<()> {
        let mut owners: BTreeMap<Entity, Entity> = BTreeMap::new();
        for entity in crate::walk::with::<Ragdoll>(world) {
            let Some(config) = entity.get::<Ragdoll>() else {
                continue;
            };
            config.validate()?;
            if !entity.contains::<crate::Transform>() {
                return Err(invalid("engine.Ragdoll requires Transform"));
            }
            let Resolution::Bones(bones) = resolve(world, config)? else {
                continue;
            };
            bone_parents(world, &bones)?;
            for bone in bones {
                if world
                    .get::<crate::simulation::PhysicsBody2D>(bone)
                    .is_some()
                    || world
                        .get::<crate::simulation::PhysicsBody3D>(bone)
                        .is_some()
                    || world
                        .get::<crate::simulation::NavigationAgent>(bone)
                        .is_some()
                {
                    return Err(invalid(
                        "Ragdoll bones cannot also have a physics body or navigation agent",
                    ));
                }
                if owners.insert(bone, entity.id()).is_some() {
                    return Err(invalid("A bone belongs to at most one ragdoll"));
                }
            }
        }
        Ok(())
    }
    fn sync(&mut self, cx: Context<'_>, world: &World) -> Result<()> {
        let Some(hub) = world.get_resource::<Hub>() else {
            return Ok(());
        };
        let Context {
            worlds,
            settings,
            frame_dt,
            ..
        } = cx;
        let commands = std::mem::take(&mut hub.lock().commands);
        // The animation advanced by this frame's delta since the previous sample.
        let dt = frame_dt;
        let regroup = self.groups.as_ref().is_some_and(|(layers, materials)| {
            *layers != settings.layers || *materials != settings.materials
        });
        self.groups = Some((settings.layers.clone(), settings.materials.clone()));
        let mut present: Vec<(Entity, Ragdoll)> = crate::walk::with::<Ragdoll>(world)
            .filter_map(|e| Some((e.id(), e.get::<Ragdoll>()?.clone())))
            .collect();
        present.sort_by_key(|(e, _)| *e);
        let gone: Vec<Entity> = self
            .rigs
            .keys()
            .filter(|e| present.iter().all(|(p, _)| p != *e))
            .copied()
            .collect();
        for entity in gone {
            self.destroy(worlds, entity);
        }
        hub.lock()
            .status
            .retain(|e, _| present.iter().any(|(p, _)| p == e));
        let pass = SyncPass {
            settings,
            world,
            hub,
            dt,
            commands: &commands,
            regroup,
        };
        for (entity, config) in &present {
            self.sync_one(worlds, &pass, *entity, config)?;
        }
        Ok(())
    }
    fn before_substep(&mut self, cx: Context<'_>, dt: f32) -> Result<()> {
        self.tick += dt;
        for rig in self.rigs.values_mut() {
            if rig.built.is_none() {
                continue;
            }
            // The pose before the step is the start of the interpolation toward its result.
            rig.previous = rig.bone_poses(&*cx.worlds)?;
            rig.apply_drives(cx.worlds, cx.progress)?;
        }
        Ok(())
    }
    #[allow(clippy::expect_used)] // Invariant: the component was read at the top of the iteration.
    fn after_step(&mut self, cx: Context<'_>, world: &mut World) -> Result<()> {
        let tick = std::mem::take(&mut self.tick);
        let worlds = &*cx.worlds;
        let entities: Vec<Entity> = self.rigs.keys().copied().collect();
        for entity in entities {
            let Some(config) = world.get::<Ragdoll>(entity).cloned() else {
                continue;
            };
            let Some(rig) = self.rigs.get_mut(&entity) else {
                continue;
            };
            if rig.built.is_none() {
                continue;
            }
            let outcome = finish(rig, worlds, world, &config, tick)?;
            if let Some(hub) = world.get_resource::<Hub>() {
                hub.lock().status.insert(entity, outcome.status);
            }
            if outcome.settled {
                self.pending.push((
                    entity,
                    "settled",
                    json!({"mode":rig.active.as_str(),"seconds":rig.slow}),
                ));
            }
            if outcome.faded {
                world
                    .get_mut::<Ragdoll>(entity)
                    .expect("checked above")
                    .mode = RagdollMode::Animated;
                self.change_mode(entity, RagdollMode::Animated);
            }
        }
        for (entity, event, payload) in std::mem::take(&mut self.pending) {
            emit(world, &*self, event, entity, None, payload)?;
        }
        Ok(())
    }
    fn after_frame(&mut self, cx: Context<'_>, world: &mut World, frame: Frame) -> Result<()> {
        // The animation service rewrote the bones this frame; put the physics pose back on
        // top of it, blended between the previous and the latest step when interpolating.
        let alpha = if cx.settings.interpolation == Interpolation::Interpolate {
            frame.alpha
        } else {
            1.
        };
        let worlds = &*cx.worlds;
        for (entity, rig) in &mut self.rigs {
            if rig.built != Some(true) || rig.active == RagdollMode::Animated {
                continue;
            }
            let Some(config) = world.get::<Ragdoll>(*entity).cloned() else {
                continue;
            };
            write_pose(rig, worlds, world, &config, alpha)?;
        }
        Ok(())
    }
}
