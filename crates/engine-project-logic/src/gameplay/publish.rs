//! Publishing the ability system's events as bounded engine events.
use super::{
    EVENT_ACTIVATED, EVENT_ATTRIBUTE_CHANGED, EVENT_CANCELLED, EVENT_COMMITTED,
    EVENT_EFFECT_APPLIED, EVENT_EFFECT_REMOVED, EVENT_ENDED, EVENT_FAILED, Gameplay, GameplayEvent,
    MAX_ATTRIBUTE_EVENTS_PER_TICK, MAX_EVENTS_PER_TICK,
};
use crate::{EngineEvent, runtime::AuthoredId};
use bevy_ecs::prelude::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn authored(world: &World, entity: Entity) -> Option<String> {
    world.get_entity(entity).ok()?;
    Some(
        world
            .get::<AuthoredId>(entity)
            .map_or_else(|| format!("entity:{}", entity.to_bits()), |a| a.id.clone()),
    )
}

/// `f32` as the shortest decimal JSON number.
fn num(v: f32) -> Value {
    v.to_string()
        .parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map_or(Value::Null, Value::Number)
}

/// Drains the system's events into engine events (targeted at the actor), coalescing
/// attribute changes and honouring the per-tick budgets.
pub(super) fn publish(world: &mut World, service: &mut Gameplay) {
    let Some(runtime) = service.runtime.as_mut() else {
        return;
    };
    let events = runtime.system.drain_events();
    let mut out: Vec<EngineEvent> = Vec::new();
    let mut attributes: BTreeMap<(u64, String), usize> = BTreeMap::new();
    let actor_of = |id: u64| {
        let e = Entity::from_bits(id);
        world.get_entity(e).is_ok().then_some(e)
    };
    for event in events {
        let (actor, name, source, payload) = match event {
            GameplayEvent::AbilityActivated {
                actor,
                ability,
                instance,
                target,
                predicted,
            } => (
                actor,
                EVENT_ACTIVATED.to_owned(),
                None,
                json!({"ability":ability,"instance":instance.0,
                    "target":target.and_then(|t| authored(world, Entity::from_bits(t))),
                    "predicted":predicted}),
            ),
            GameplayEvent::AbilityCommitted {
                actor,
                ability,
                instance,
            } => (
                actor,
                EVENT_COMMITTED.to_owned(),
                None,
                json!({"ability":ability,"instance":instance.0}),
            ),
            GameplayEvent::AbilityEnded {
                actor,
                ability,
                instance,
            } => (
                actor,
                EVENT_ENDED.to_owned(),
                None,
                json!({"ability":ability,"instance":instance.0}),
            ),
            GameplayEvent::AbilityCancelled {
                actor,
                ability,
                instance,
                reason,
            } => (
                actor,
                EVENT_CANCELLED.to_owned(),
                None,
                json!({"ability":ability,"instance":instance.0,"reason":reason.as_str()}),
            ),
            GameplayEvent::AbilityFailed {
                actor,
                ability,
                reason,
            } => (
                actor,
                EVENT_FAILED.to_owned(),
                None,
                json!({"ability":ability,"reason":reason.as_str()}),
            ),
            GameplayEvent::EffectApplied {
                target,
                source,
                effect,
                handle,
                stacks,
                predicted,
            } => (
                target,
                EVENT_EFFECT_APPLIED.to_owned(),
                actor_of(source),
                json!({"effect":effect,"handle":handle.map(|h| h.0),"stacks":stacks,
                    "source":authored(world, Entity::from_bits(source)),"predicted":predicted}),
            ),
            GameplayEvent::EffectRemoved {
                target,
                effect,
                handle,
                reason,
            } => (
                target,
                EVENT_EFFECT_REMOVED.to_owned(),
                None,
                json!({"effect":effect,"handle":handle.0,"reason":reason.as_str()}),
            ),
            GameplayEvent::AttributeChanged {
                actor,
                attribute,
                old,
                new,
                base,
            } => {
                if actor_of(actor).is_none() {
                    continue;
                }
                if let Some(&i) = attributes.get(&(actor, attribute.clone())) {
                    out[i].payload["new"] = num(new);
                    out[i].payload["base"] = num(base);
                    continue;
                }
                if service.attribute_events >= MAX_ATTRIBUTE_EVENTS_PER_TICK {
                    service.dropped_events += 1;
                    continue;
                }
                service.attribute_events += 1;
                attributes.insert((actor, attribute.clone()), out.len());
                (
                    actor,
                    EVENT_ATTRIBUTE_CHANGED.to_owned(),
                    None,
                    json!({"attribute":attribute,"old":num(old),"new":num(new),"base":num(base)}),
                )
            }
            GameplayEvent::Custom {
                actor,
                event,
                payload,
            } => (actor, event, None, payload),
            // An event kind this version does not publish.
            _ => {
                service.dropped_events += 1;
                continue;
            }
        };
        let Some(target) = actor_of(actor) else {
            continue;
        };
        if service.emitted >= MAX_EVENTS_PER_TICK {
            service.dropped_events += 1;
            continue;
        }
        service.emitted += 1;
        out.push(EngineEvent {
            name,
            source,
            target: Some(target),
            payload,
        });
    }
    let count = out.len() as u64;
    if count > 0 && crate::emit_events(world, out).is_err() {
        service.dropped_events += count;
    }
}
