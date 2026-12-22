//! The destruction [`Feature`]: validation, pre-fracture, contact loads and event delivery.
use super::geometry::compute;
use super::spawn::execute;
use super::{Cached, Destructible3D, DestructionState, Event, Fractured, Parts};
use crate::Result;
use crate::simulation::invalid;
use crate::simulation::physics::{Context, Feature, PhysicsBody3D, Resolved, Shape, emit};
use bevy_ecs::prelude::*;
use glam::Vec3;
use std::collections::BTreeSet;
use std::sync::Arc;

pub(super) fn deliver(world: &mut World, events: Vec<Event>) -> Result<()> {
    for event in events {
        if world.get_entity(event.target).is_ok() {
            emit(
                world,
                &Destruction,
                event.name,
                event.target,
                None,
                event.payload,
            )?;
        }
    }
    Ok(())
}

pub(in crate::simulation::physics) struct Destruction;
impl Feature for Destruction {
    fn name(&self) -> &'static str {
        "destruction"
    }
    fn register_components(&self, app: &mut engine_core::EngineApp) -> Result<()> {
        if !app.world().contains_resource::<DestructionState>() {
            app.world_mut().insert_resource(DestructionState::default());
        }
        crate::register_component::<Destructible3D>(app, "engine.Destructible3D", 1)
    }
    fn validate(&self, world: &World, _settings: &Resolved) -> Result<()> {
        for entity in crate::walk::with::<Destructible3D>(world) {
            let Some(config) = entity.get::<Destructible3D>() else {
                continue;
            };
            config.check()?;
            if entity.contains::<Fractured>() {
                continue;
            }
            let Some(body) = entity.get::<PhysicsBody3D>() else {
                return Err(invalid(
                    "engine.Destructible3D requires engine.PhysicsBody3D",
                ));
            };
            if config.mesh.is_none() && !matches!(body.shape, Shape::Box | Shape::ConvexHull) {
                return Err(invalid(
                    "engine.Destructible3D needs a box or convex_hull body, or an authored mesh",
                ));
            }
        }
        Ok(())
    }
    fn sync(&mut self, cx: Context<'_>, world: &World) -> Result<()> {
        let Some(state) = world.get_resource::<DestructionState>() else {
            return Ok(());
        };
        let mut live = BTreeSet::new();
        for (entity, record) in &cx.bodies.three {
            let Some(config) = world.get::<Destructible3D>(*entity) else {
                continue;
            };
            if !config.prefracture || world.get::<Fractured>(*entity).is_some() {
                continue;
            }
            live.insert(*entity);
            let scale = record.pose.0;
            if !state.fresh(*entity, config, &record.config, scale) {
                let fracture = Arc::new(compute(config, &record.config, scale, None)?);
                state.cache().insert(
                    *entity,
                    Cached {
                        config: config.clone(),
                        body: record.config.clone(),
                        scale,
                        fracture,
                    },
                );
            }
        }
        state.cache().retain(|entity, _| live.contains(entity));
        Ok(())
    }
    fn after_substep(&mut self, cx: Context<'_>, world: &mut World, dt: f32) -> Result<()> {
        if !world.contains_resource::<DestructionState>() {
            return Ok(());
        }
        let mut loads = Vec::new();
        let mut stale = Vec::new();
        let state = world.resource::<DestructionState>();
        for entity in cx.bodies.three.keys() {
            let Some(config) = world.get::<Destructible3D>(*entity) else {
                continue;
            };
            if world.get::<Fractured>(*entity).is_some() {
                continue;
            }
            if let Some(refusal) = state.refused.get(entity) {
                if refusal.config == *config && refusal.body == cx.bodies.three[entity].config {
                    continue;
                }
                stale.push(*entity);
            }
            let id = entity.to_bits();
            if cx.worlds.three.is_sleeping(id) != Ok(false) {
                continue;
            }
            let Ok(contact) = cx.worlds.three.contact_impulse(id) else {
                continue;
            };
            if contact.impulse > 0. {
                loads.push((
                    *entity,
                    contact,
                    config.health.is_some(),
                    config.damage_floor,
                ));
            }
        }
        let mut state = world.resource_mut::<DestructionState>();
        state.tick_time += dt;
        for entity in stale {
            // The component or body was edited since the refusal: try again.
            state.refused.remove(&entity);
        }
        state
            .refused
            .retain(|entity, _| cx.bodies.three.contains_key(entity));
        for (entity, contact, tracks_damage, floor) in loads {
            let load = state.pending.entry(entity).or_default();
            if contact.impulse > load.peak_impulse {
                load.peak_impulse = contact.impulse;
                load.peak_force = contact.impulse / dt;
                load.point = Some(Vec3::from(contact.point));
            }
            if tracks_damage && contact.impulse > floor {
                load.damage += contact.impulse - floor;
            }
        }
        Ok(())
    }
    fn after_step(&mut self, cx: Context<'_>, world: &mut World) -> Result<()> {
        if !world.contains_resource::<DestructionState>() {
            return Ok(());
        }
        let Context {
            worlds,
            bodies,
            settings,
            ..
        } = cx;
        let events = world.resource_scope(|world, mut state: Mut<DestructionState>| {
            let mut events = Vec::new();
            for (entity, trigger) in state.collect_triggers(world) {
                let parts = Parts {
                    worlds: &mut *worlds,
                    bodies,
                    settings,
                };
                // A refusal must not abort the step: the next impact would only refuse again.
                if let Err(error) = execute(parts, world, &mut state, entity, &trigger, &mut events)
                {
                    state.refuse(world, bodies, entity, &error, &mut events);
                }
            }
            state.tick_debris(worlds, world, &mut events);
            Ok::<_, crate::Error>(events)
        })?;
        deliver(world, events)
    }
}
