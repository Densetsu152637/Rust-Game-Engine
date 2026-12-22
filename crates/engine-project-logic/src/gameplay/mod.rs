//! Gameplay abilities in the runtime (`engine-gameplay` wrapped for projects).
//!
//! * The `gameplay` asset kind: one JSON [`Definitions`] document holding attribute sets,
//!   effects and abilities, validated with the project (`project_validate`).
//! * `engine.AbilitySystem` ([`AbilitySystemComponent`]): which attribute sets, initial
//!   values, granted abilities, initial effects and loose tags an entity starts with.
//! * The service: one [`GameplayRuntime`] per scene (every component must name the same
//!   definitions asset), stepped once per tick before behavior trees.
//! * Events `ability.*`, `effect.*`, `attribute.changed` and authored `emit_event` steps,
//!   targeted at the actor, bounded per tick.
//! * Native API: [`register_ability_behaviour`], [`try_activate_ability`],
//!   [`apply_effect`], [`attribute`], [`has_tag`] and friends; [`with_abilities`] for
//!   prediction-ledger calls.
//! * The `engine.activate_ability` / `engine.wait_ability_end` tree tasks and the
//!   `abilities` runtime snapshot telemetry.
//!
//! See `docs/gameplay-abilities.md`.
use crate::{EngineEvent, Error, Result};
use bevy_ecs::prelude::*;
use engine_core::EngineApp;
pub use engine_gameplay::ability::{
    self as gas, AbilityBehaviour, AbilityRuntime, AbilitySystem, ActivationRequest, ActorInit,
    ApplyFailure, AttributeValue, BehaviourContext, BehaviourFactory, BehaviourRegistry,
    BehaviourStatus, CancelReason, Definitions, EffectHandle, EffectInfo, FailReason,
    GameplayEvent, InstanceId, Library, Outcome,
};
use std::collections::BTreeMap;

mod native;
pub mod progression;
mod publish;
mod service;
pub(crate) mod tasks;
mod telemetry;

pub use native::{
    activate_ability, add_tag, apply_effect, attribute, cancel_ability, cancel_instance, effects,
    has_tag, instance_outcome, is_ability_active, remove_effect, remove_tag, send_gameplay_event,
    tags, try_activate_ability, with_abilities,
};
pub use service::{prepare, shutdown, step};
pub use telemetry::{AbilitiesStatus, ActorStatus, AttributeStatus, EffectStatus, status};

pub use engine_project_core::gameplay::{
    ABILITY_SYSTEM, ASSET_KIND, AbilitySystemComponent, GrantedAbility, InitialEffect,
    MAX_DOCUMENT_BYTES, descriptor, load_definitions, validate_scene,
};

/// Engine events the service emits per tick; the rest are dropped and counted.
pub const MAX_EVENTS_PER_TICK: usize = 256;
/// Of those, `attribute.changed` events (coalesced per actor and attribute per batch).
pub const MAX_ATTRIBUTE_EVENTS_PER_TICK: usize = 128;
/// Actors listed in telemetry.
pub const STATUS_MAX_ACTORS: usize = 16;
const STATUS_MAX_ITEMS: usize = 16;
/// Event handler that turns any bound event into a gameplay event of the same name on
/// the bound entity (instigator = the event's source).
pub const TRIGGER_HANDLER: &str = "engine.trigger_ability";

/// Emitted when an ability activates.
pub const EVENT_ACTIVATED: &str = "ability.activated";
/// Emitted when an ability commits.
pub const EVENT_COMMITTED: &str = "ability.committed";
/// Emitted when an ability instance ends.
pub const EVENT_ENDED: &str = "ability.ended";
/// Emitted when an ability instance is cancelled.
pub const EVENT_CANCELLED: &str = "ability.cancelled";
/// Emitted when an activation is refused.
pub const EVENT_FAILED: &str = "ability.failed";
/// Emitted when an effect is applied.
pub const EVENT_EFFECT_APPLIED: &str = "effect.applied";
/// Emitted when an effect is removed.
pub const EVENT_EFFECT_REMOVED: &str = "effect.removed";
/// Emitted when an attribute changes (coalesced per batch).
pub const EVENT_ATTRIBUTE_CHANGED: &str = "attribute.changed";

/// The ability runtime with the Bevy world as host.
pub type GameplayRuntime = AbilityRuntime<World>;

/// The service resource: native behaviour registry and the live runtime.
#[derive(Resource, Default)]
pub struct Gameplay {
    registry: BehaviourRegistry<World>,
    runtime: Option<GameplayRuntime>,
    definitions: Option<String>,
    configs: BTreeMap<Entity, AbilitySystemComponent>,
    dropped_events: u64,
    emitted: usize,
    attribute_events: usize,
}

impl Gameplay {
    /// The live ability runtime; `None` while the scene has no `engine.AbilitySystem`.
    pub fn runtime(&self) -> Option<&GameplayRuntime> {
        self.runtime.as_ref()
    }
}

pub(crate) fn register(app: &mut EngineApp) -> Result<()> {
    crate::register_component::<AbilitySystemComponent>(app, ABILITY_SYSTEM, 1)?;
    app.world_mut().insert_resource(Gameplay::default());
    progression::register(app)?;
    crate::register_event_handler(app, TRIGGER_HANDLER, trigger_handler)
}

fn trigger_handler(world: &mut World, entity: Entity, event: &EngineEvent) -> Result<()> {
    match send_gameplay_event(world, entity, &event.name, event.source) {
        Err(e) if e.diagnostics[0].code == "gameplay.unavailable" => Ok(()),
        other => other.map(|_| ()),
    }
}

/// Registers a native ability behaviour under `name` for abilities whose `native` names
/// it. Register before the runtime starts (later registrations also reach a running
/// service).
///
/// # Errors
/// `gameplay.unavailable` for an `app` that is not a project runtime, and
/// `gameplay.behaviour.duplicate` for a repeated or invalid name.
pub fn register_ability_behaviour(
    app: &mut EngineApp,
    name: &str,
    factory: BehaviourFactory<World>,
) -> Result<()> {
    let mut service = app
        .world_mut()
        .get_resource_mut::<Gameplay>()
        .ok_or_else(|| {
            Error::new(
                "gameplay.unavailable",
                "register_ability_behaviour needs a project runtime",
            )
        })?;
    let duplicate = |m| Error::new("gameplay.behaviour.duplicate", m);
    service
        .registry
        .register(name, factory)
        .map_err(duplicate)?;
    if let Some(runtime) = service.runtime.as_mut() {
        runtime
            .registry_mut()
            .register(name, factory)
            .map_err(duplicate)?;
    }
    Ok(())
}
