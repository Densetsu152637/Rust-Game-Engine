//! The joints [`Feature`]: component registration, validation, sync and break events.
use super::sync::{check_scene, sync_dimension};
use super::world::Sim;
use super::{Joints, PhysicsJoint2D, PhysicsJoint3D};
use crate::Result;
use crate::simulation::physics::{Context, Feature, PhysicsBody2D, PhysicsBody3D, Resolved, emit};
use bevy_ecs::prelude::*;
use serde_json::{Value, json};

fn authored(world: &World, entity: Entity) -> Value {
    world
        .get::<crate::AuthoredId>(entity)
        .map_or(Value::Null, |id| json!(id.id))
}
impl Feature for Joints {
    fn name(&self) -> &'static str {
        "joints"
    }
    fn register_components(&self, app: &mut engine_core::EngineApp) -> Result<()> {
        crate::register_component::<PhysicsJoint2D>(app, "engine.PhysicsJoint2D", 1)?;
        crate::register_component::<PhysicsJoint3D>(app, "engine.PhysicsJoint3D", 1)
    }
    fn validate(&self, world: &World, _settings: &Resolved) -> Result<()> {
        check_scene::<PhysicsJoint2D>(world, |w, e| w.get::<PhysicsBody2D>(e).is_some())?;
        check_scene::<PhysicsJoint3D>(world, |w, e| w.get::<PhysicsBody3D>(e).is_some())
    }
    fn sync(&mut self, cx: Context<'_>, world: &World) -> Result<()> {
        let worlds = cx.worlds;
        sync_dimension(
            &mut worlds.two,
            cx.bodies,
            &mut self.two,
            (&mut worlds.starved, &mut worlds.starved_new),
            world,
        )?;
        sync_dimension(
            &mut worlds.three,
            cx.bodies,
            &mut self.three,
            (&mut worlds.starved, &mut worlds.starved_new),
            world,
        )
    }
    fn after_substep(&mut self, cx: Context<'_>, world: &mut World, _dt: f32) -> Result<()> {
        let events = [(2, cx.worlds.two.drain()), (3, cx.worlds.three.drain())];
        for (dimension, events) in events {
            for event in events {
                let Some(joint) = Entity::try_from_bits(event.id) else {
                    continue;
                };
                let ends = if dimension == 2 {
                    self.two.get(&joint).map(|l| (l.first, l.second))
                } else {
                    self.three.get(&joint).map(|l| (l.first, l.second))
                };
                match dimension {
                    2 => {
                        if let Some(live) = self.two.get_mut(&joint) {
                            live.broken = true;
                        }
                    }
                    _ => {
                        if let Some(live) = self.three.get_mut(&joint) {
                            live.broken = true;
                        }
                    }
                }
                let (first, second) = ends.unzip();
                let payload = json!({
                    "dimension": dimension,
                    "joint": authored(world, joint),
                    "force": event.force,
                    "torque": event.torque,
                    "body_a": first.map_or(Value::Null, |e| authored(world, e)),
                    "body_b": second.map_or(Value::Null, |e| authored(world, e)),
                });
                let mut targets = vec![joint];
                targets.extend([first, second].into_iter().flatten());
                targets.dedup();
                for target in targets {
                    if world.get_entity(target).is_ok() {
                        emit(world, self, "broken", target, Some(joint), payload.clone())?;
                    }
                }
            }
        }
        Ok(())
    }
}
