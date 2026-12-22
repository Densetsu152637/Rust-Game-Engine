//! The native API: calls against the live ability runtime.
use super::{
    AbilitySystem, ActivationRequest, ApplyFailure, AttributeValue, EffectHandle, EffectInfo,
    FailReason, Gameplay, GameplayRuntime, InstanceId, Outcome, publish::publish,
    service::with_service,
};
use crate::{Error, Result};
use bevy_ecs::prelude::*;

fn unavailable() -> Error {
    Error::new(
        "gameplay.unavailable",
        "no ability system is running (no engine.AbilitySystem in the scene, or called from inside an ability behaviour)",
    )
}

/// Runs `run` against the live runtime with the world, then delivers behaviour ends and
/// publishes the resulting events. Use it for prediction-ledger calls:
/// `with_abilities(world, |_, rt| ledger.confirm(key, &mut rt.system))`.
///
/// # Errors
/// No running ability system.
pub fn with_abilities<T>(
    world: &mut World,
    run: impl FnOnce(&mut World, &mut GameplayRuntime) -> T,
) -> Result<T> {
    with_service(world, |world, service| {
        let out = {
            let runtime = service.runtime.as_mut()?;
            let out = run(world, runtime);
            runtime.deliver_ends(world);
            out
        };
        publish(world, service);
        Some(out)
    })
    .flatten()
    .ok_or_else(unavailable)
}

/// Tries to activate a granted ability on `actor`. A refusal (`ability.failed`) is the
/// inner `Err`.
///
/// # Errors
/// No running ability system.
pub fn try_activate_ability(
    world: &mut World,
    actor: Entity,
    ability: &str,
    target: Option<Entity>,
) -> Result<std::result::Result<InstanceId, FailReason>> {
    let mut request = ActivationRequest::new(actor.to_bits(), ability);
    request.target = target.map(Entity::to_bits);
    activate_ability(world, request)
}

/// [`try_activate_ability`] with a full request (source, prediction key).
///
/// # Errors
/// No running ability system.
pub fn activate_ability(
    world: &mut World,
    request: ActivationRequest,
) -> Result<std::result::Result<InstanceId, FailReason>> {
    with_abilities(world, |world, rt| rt.try_activate(world, request))
}

/// Applies `effect` from `source` to `target` at `level`. Instant effects return
/// `Ok(None)`.
///
/// # Errors
/// No running ability system. A refused application is the inner `Err`.
pub fn apply_effect(
    world: &mut World,
    source: Entity,
    target: Entity,
    effect: &str,
    level: u32,
) -> Result<std::result::Result<Option<EffectHandle>, ApplyFailure>> {
    with_abilities(world, |_, rt| {
        rt.system
            .apply_effect(source.to_bits(), target.to_bits(), effect, level, None)
    })
}

/// Removes an active effect from `target`; returns whether it was there.
///
/// # Errors
/// No running ability system.
pub fn remove_effect(world: &mut World, target: Entity, handle: EffectHandle) -> Result<bool> {
    with_abilities(world, |_, rt| {
        rt.system.remove_effect(target.to_bits(), handle)
    })
}

/// Cancels every active instance of `ability` on `actor`; returns how many.
///
/// # Errors
/// No running ability system.
pub fn cancel_ability(world: &mut World, actor: Entity, ability: &str) -> Result<usize> {
    with_abilities(world, |_, rt| {
        rt.system.cancel_ability(actor.to_bits(), ability)
    })
}

/// Cancels one ability instance; returns whether it was active.
///
/// # Errors
/// No running ability system.
pub fn cancel_instance(world: &mut World, instance: InstanceId) -> Result<bool> {
    with_abilities(world, |_, rt| rt.system.cancel_instance(instance))
}

/// Sends a gameplay event to `actor`: every granted ability it triggers tries to
/// activate. Returns how many activated.
///
/// # Errors
/// No running ability system.
pub fn send_gameplay_event(
    world: &mut World,
    actor: Entity,
    event: &str,
    instigator: Option<Entity>,
) -> Result<usize> {
    with_abilities(world, |world, rt| {
        rt.send_event(
            world,
            actor.to_bits(),
            event,
            instigator.map(Entity::to_bits),
            None,
        )
        .iter()
        .filter(|(_, r)| r.is_ok())
        .count()
    })
}

/// Adds a loose tag.
///
/// # Errors
/// No running ability system, unknown actor or invalid tag.
pub fn add_tag(world: &mut World, actor: Entity, tag: &str) -> Result<()> {
    with_abilities(world, |_, rt| rt.system.add_loose_tag(actor.to_bits(), tag))?
        .map_err(|m| Error::new("gameplay.tag.invalid", m))
}

/// Removes one count of a loose tag.
///
/// # Errors
/// No running ability system.
pub fn remove_tag(world: &mut World, actor: Entity, tag: &str) -> Result<bool> {
    with_abilities(world, |_, rt| {
        rt.system.remove_loose_tag(actor.to_bits(), tag)
    })
}

fn system(world: &World) -> Option<&AbilitySystem> {
    world
        .get_resource::<Gameplay>()?
        .runtime
        .as_ref()
        .map(|r| &r.system)
}

/// Base and current value of an attribute.
pub fn attribute(world: &World, actor: Entity, name: &str) -> Option<AttributeValue> {
    system(world)?.attribute(actor.to_bits(), name)
}

/// Whether `actor` owns `tag` (exactly, or the tag or a descendant).
pub fn has_tag(world: &World, actor: Entity, tag: &str, exact: bool) -> bool {
    system(world).is_some_and(|s| s.has_tag(actor.to_bits(), tag, exact))
}

/// Owned tags, ordered by name.
pub fn tags(world: &World, actor: Entity) -> Vec<String> {
    system(world)
        .and_then(|s| s.tags(actor.to_bits()))
        .map_or_else(Vec::new, |t| t.iter().map(|(k, _)| k.to_owned()).collect())
}

/// Active effects on `actor`.
pub fn effects(world: &World, actor: Entity) -> Vec<EffectInfo> {
    system(world).map_or_else(Vec::new, |s| s.effects(actor.to_bits()))
}

/// How an ability instance stands; `None` without a running system or for an unknown instance.
pub fn instance_outcome(world: &World, instance: InstanceId) -> Option<Outcome> {
    system(world)?.outcome(instance)
}

/// Whether `actor` has an active instance of `ability`.
pub fn is_ability_active(world: &World, actor: Entity, ability: &str) -> bool {
    system(world).is_some_and(|s| s.is_active(actor.to_bits(), ability))
}
