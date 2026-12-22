//! The service's lifecycle: syncing the runtime with the world's components and stepping
//! it once per tick.
use super::{
    AbilityRuntime, AbilitySystem, AbilitySystemComponent, ApplyFailure, Gameplay,
    load_definitions, progression, publish::publish,
};
use crate::{Error, Project, Result};
use bevy_ecs::prelude::*;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) fn with_service<T>(
    world: &mut World,
    run: impl FnOnce(&mut World, &mut Gameplay) -> T,
) -> Option<T> {
    let mut service = world.remove_resource::<Gameplay>()?;
    let out = run(world, &mut service);
    world.insert_resource(service);
    Some(out)
}

fn project(world: &World) -> Option<Arc<Project>> {
    world
        .get_resource::<crate::runtime::ProjectResource>()
        .map(|p| p.0.clone())
}

/// Brings the service in line with the world; called at runtime start and after scene
/// transitions.
///
/// # Errors
/// The progression errors of [`progression::prepare`],
/// `gameplay.definitions.mixed` when ability systems name different assets, the errors of
/// loading that asset, and `gameplay.component.invalid` for a component the system
/// refuses. A world without a project is `Ok`.
pub fn prepare(world: &mut World) -> Result<()> {
    let Some(project) = project(world) else {
        return Ok(());
    };
    with_service(world, |world, service| sync(world, service, &project)).transpose()?;
    progression::prepare(world)
}

/// Syncs components, then advances effects and ability instances by `dt`. Runs once per
/// tick before behavior trees.
///
/// # Errors
/// The progression errors of [`progression::step`],
/// `gameplay.definitions.mixed` when ability systems name different assets, the errors of
/// loading that asset, and `gameplay.component.invalid` for a component the system
/// refuses. A world without a project is `Ok`.
pub fn step(world: &mut World, dt: f32) -> Result<()> {
    let Some(project) = project(world) else {
        return Ok(());
    };
    progression::step(world, dt)?;
    with_service(world, |world, service| -> Result<()> {
        service.emitted = 0;
        service.attribute_events = 0;
        sync(world, service, &project)?;
        if let Some(runtime) = service.runtime.as_mut() {
            runtime.step(world, dt);
        }
        publish(world, service);
        Ok(())
    })
    .transpose()?;
    Ok(())
}

/// Cancels every instance without events; called when the runtime stops.
pub fn shutdown(world: &mut World) {
    progression::shutdown(world);
    with_service(world, |world, service| {
        if let Some(runtime) = service.runtime.as_mut() {
            runtime.shutdown(world);
            runtime.system.drain_events();
        }
    });
}

fn sync(world: &mut World, service: &mut Gameplay, project: &Project) -> Result<()> {
    let configs: BTreeMap<Entity, AbilitySystemComponent> = world
        .query::<(Entity, &AbilitySystemComponent)>()
        .iter(world)
        .map(|(e, c)| (e, c.clone()))
        .collect();
    let mut wanted: Option<&str> = None;
    for config in configs.values() {
        match wanted {
            Some(id) if id != config.definitions => {
                return Err(Error::new(
                    "gameplay.definitions.mixed",
                    "every engine.AbilitySystem must use one gameplay asset",
                ));
            }
            _ => wanted = Some(&config.definitions),
        }
    }
    if wanted != service.definitions.as_deref() {
        if let Some(runtime) = service.runtime.as_mut() {
            runtime.shutdown(world);
        }
        service.runtime = match wanted {
            Some(id) => Some(AbilityRuntime::new(
                AbilitySystem::new(load_definitions(project, id)?),
                service.registry.clone(),
            )),
            None => None,
        };
        service.definitions = wanted.map(str::to_owned);
        service.configs.clear();
    }
    let Some(runtime) = service.runtime.as_mut() else {
        return Ok(());
    };
    let stale: Vec<Entity> = service
        .configs
        .iter()
        .filter(|(e, c)| configs.get(e) != Some(c))
        .map(|(e, _)| *e)
        .collect();
    for entity in stale {
        runtime.remove_actor(world, entity.to_bits());
        service.configs.remove(&entity);
    }
    for (entity, config) in configs {
        if service.configs.contains_key(&entity) {
            continue;
        }
        let actor = entity.to_bits();
        let invalid = |m: String| Error::new("gameplay.component.invalid", m);
        runtime
            .system
            .add_actor(actor, &config.init())
            .map_err(|e| invalid(e.into()))?;
        for effect in &config.effects {
            // Requirements and capacity are runtime outcomes, not authoring errors.
            if let Err(ApplyFailure::UnknownEffect) =
                runtime
                    .system
                    .apply_effect(actor, actor, &effect.effect, effect.level, None)
            {
                return Err(invalid(format!("unknown effect {:?}", effect.effect)));
            }
        }
        service.configs.insert(entity, config);
    }
    publish(world, service);
    Ok(())
}
