//! Bounded telemetry: the `abilities` entry of the runtime snapshot.
use super::{Gameplay, STATUS_MAX_ACTORS, STATUS_MAX_ITEMS, publish::authored};
use bevy_ecs::prelude::*;
use serde::Serialize;
use std::collections::BTreeMap;

/// Telemetry for one attribute.
#[derive(Clone, Debug, Serialize)]
pub struct AttributeStatus {
    /// Attribute name.
    pub name: String,
    /// Base value.
    pub base: f32,
    /// Current value.
    pub current: f32,
}

/// Telemetry for one active effect.
#[derive(Clone, Debug, Serialize)]
pub struct EffectStatus {
    /// Effect id.
    pub effect: String,
    /// Number of stacks.
    pub stacks: u32,
    /// Seconds left; absent for infinite effects.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining: Option<f32>,
    /// Whether the effect is a prediction.
    pub predicted: bool,
}

/// Telemetry for one actor.
#[derive(Clone, Debug, Serialize)]
pub struct ActorStatus {
    /// Authored entity id.
    pub entity: String,
    /// The first 16 attributes in evaluation order.
    pub attributes: Vec<AttributeStatus>,
    /// The first 16 owned tags by name.
    pub tags: Vec<String>,
    /// The first 16 active effects by handle.
    pub effects: Vec<EffectStatus>,
    /// Active ability instances (at most 8).
    pub active: Vec<String>,
    /// Number of granted abilities.
    pub granted: usize,
}

/// The `abilities` entry of the runtime snapshot.
#[derive(Clone, Debug, Serialize)]
pub struct AbilitiesStatus {
    /// Id of the `gameplay` asset in use.
    pub definitions: String,
    /// Actors in the ability system.
    pub actors: usize,
    /// Active effects of all actors.
    pub active_effects: usize,
    /// Active ability instances.
    pub active_abilities: usize,
    /// Predictions not yet confirmed or rejected.
    pub pending_predictions: usize,
    /// Events the service dropped.
    pub dropped_events: u64,
    /// The first [`STATUS_MAX_ACTORS`] actors by authored id.
    pub listed: Vec<ActorStatus>,
}

/// Bounded telemetry; `None` without ability systems.
pub fn status(world: &World) -> Option<AbilitiesStatus> {
    let service = world.get_resource::<Gameplay>()?;
    let system = &service.runtime.as_ref()?.system;
    let ids = system.actor_ids();
    if ids.is_empty() {
        return None;
    }
    let mut listed: BTreeMap<String, ActorStatus> = BTreeMap::new();
    let mut active_effects = 0;
    for &id in &ids {
        let effects = system.effects(id);
        active_effects += effects.len();
        let Some(entity) = authored(world, Entity::from_bits(id)) else {
            continue;
        };
        listed.insert(
            entity.clone(),
            ActorStatus {
                entity,
                attributes: system
                    .attributes(id)
                    .into_iter()
                    .take(STATUS_MAX_ITEMS)
                    .map(|(name, v)| AttributeStatus {
                        name,
                        base: v.base,
                        current: v.current,
                    })
                    .collect(),
                tags: system.tags(id).map_or_else(Vec::new, |t| {
                    t.iter()
                        .take(STATUS_MAX_ITEMS)
                        .map(|(k, _)| k.to_owned())
                        .collect()
                }),
                effects: effects
                    .into_iter()
                    .take(STATUS_MAX_ITEMS)
                    .map(|e| EffectStatus {
                        effect: e.effect,
                        stacks: e.stacks,
                        remaining: e.remaining,
                        predicted: e.predicted,
                    })
                    .collect(),
                active: system
                    .instances(id)
                    .into_iter()
                    .take(8)
                    .map(|i| i.ability)
                    .collect(),
                granted: system.granted(id).len(),
            },
        );
    }
    Some(AbilitiesStatus {
        definitions: service.definitions.clone().unwrap_or_default(),
        actors: ids.len(),
        active_effects,
        active_abilities: system.instance_ids().len(),
        pending_predictions: system.pending_predictions(),
        dropped_events: service.dropped_events,
        listed: listed.into_values().take(STATUS_MAX_ACTORS).collect(),
    })
}
