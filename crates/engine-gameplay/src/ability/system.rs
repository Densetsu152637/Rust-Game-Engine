//! Actors, attributes, tags and active gameplay effects.
//!
//! [`AbilitySystem`] owns every actor of a game (keyed by an opaque [`ActorId`], iterated in
//! id order), their attributes and tags, the active effects on them, ability instances and
//! the prediction journals. Everything is deterministic: no clocks, no hashing, and time
//! only advances through [`AbilitySystem::tick_effects`].
mod actor_tags;
mod attributes;
mod effects;
mod prediction;

use super::defs::{Library, ModOp};
use super::tags::{TagContainer, valid_tag};
use crate::error::ActorError;
use engine_net_predict::PredictionKey;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

/// Opaque actor id (an entity's bits in `engine-project`).
pub type ActorId = u64;

/// Most actors one system may hold.
pub const MAX_ACTORS: usize = 1024;
/// Most active effects one actor may hold.
pub const MAX_EFFECTS_PER_ACTOR: usize = 64;
/// Most ability instances one actor may run at once.
pub const MAX_INSTANCES_PER_ACTOR: usize = 8;
/// Most distinct loose tags an actor may have.
pub const MAX_LOOSE_TAGS: usize = 64;
/// Most periodic executions of one effect in one tick; later due executions are skipped.
pub const MAX_EXECUTIONS_PER_TICK: u64 = 256;
/// Finished ability outcomes remembered for [`AbilitySystem::outcome`].
pub const MAX_OUTCOMES: usize = 1024;
/// Undrained events kept; older ones are dropped and counted.
pub const MAX_PENDING_EVENTS: usize = 4096;
/// Time tolerance (seconds) for expiry, periods and waits, so accumulated `f32` steps hit
/// their exact tick.
pub const TIME_EPSILON: f64 = 1e-5;

/// Identifies an active effect; handles grow in application order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[must_use]
pub struct EffectHandle(pub u64);

/// Identifies an ability activation; ids grow in activation order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[must_use]
pub struct InstanceId(pub u64);

/// The two values of an attribute.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct AttributeValue {
    /// Value before active modifiers.
    pub base: f32,
    /// Value after active modifiers and clamping.
    pub current: f32,
}

/// An effect definition bound to a source and level, ready to apply.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectSpec {
    /// Name of the effect.
    pub effect: String,
    /// Effect level, at least 1.
    pub level: u32,
    /// Actor that applies the effect.
    pub source: ActorId,
    /// Tags every side effect of the application with this prediction key.
    pub key: Option<PredictionKey>,
    pub(crate) def: usize,
    /// Final magnitudes captured from the source when the spec was made.
    pub(crate) source_captures: Vec<Option<f32>>,
}

/// Why an effect did not apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ApplyFailure {
    /// No effect has that name or index.
    UnknownEffect,
    /// The target actor does not exist.
    UnknownActor,
    /// The target misses a required tag or holds a blocked one.
    ApplicationTags,
    /// The stack is full and the effect denies overflow.
    StackOverflow,
    /// The target holds [`MAX_EFFECTS_PER_ACTOR`] active effects.
    Capacity,
}

impl ApplyFailure {
    /// Stable snake_case name, as reported to games.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownEffect => "unknown_effect",
            Self::UnknownActor => "unknown_actor",
            Self::ApplicationTags => "application_tags",
            Self::StackOverflow => "stack_overflow",
            Self::Capacity => "capacity",
        }
    }
}

impl std::fmt::Display for ApplyFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
impl std::error::Error for ApplyFailure {}

/// Why an ability did not activate or commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FailReason {
    /// The actor does not exist.
    UnknownActor,
    /// No ability or instance matches.
    UnknownAbility,
    /// The actor was not granted the ability.
    NotGranted,
    /// A per-actor instanced ability is already running.
    AlreadyActive,
    /// An active ability blocks abilities with this one's tags.
    Blocked,
    /// The owner fails the ability's tag rule.
    OwnerTags,
    /// The instigator fails the ability's tag rule.
    SourceTags,
    /// The target fails the ability's tag rule.
    TargetTags,
    /// The ability needs a target that does not exist.
    NoTarget,
    /// The cooldown effect's tags are still held.
    Cooldown,
    /// The owner cannot pay the cost.
    Cost,
    /// The native behaviour is missing, failed to build or refused `can_activate`.
    Behaviour,
    /// The actor already runs [`MAX_INSTANCES_PER_ACTOR`] instances.
    Capacity,
}

impl FailReason {
    /// Stable snake_case name, as reported to games.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownActor => "unknown_actor",
            Self::UnknownAbility => "unknown_ability",
            Self::NotGranted => "not_granted",
            Self::AlreadyActive => "already_active",
            Self::Blocked => "blocked",
            Self::OwnerTags => "owner_tags",
            Self::SourceTags => "source_tags",
            Self::TargetTags => "target_tags",
            Self::NoTarget => "no_target",
            Self::Cooldown => "cooldown",
            Self::Cost => "cost",
            Self::Behaviour => "behaviour",
            Self::Capacity => "capacity",
        }
    }
}

impl std::fmt::Display for FailReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
impl std::error::Error for FailReason {}

/// Why an active effect was removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RemoveReason {
    /// Its duration ended.
    Expired,
    /// The game removed it.
    Removed,
    /// Another effect or call removed it by tag.
    RemovedByTags,
    /// The prediction that applied it was undone.
    PredictionUndone,
}

impl RemoveReason {
    /// Stable snake_case name, as reported to games.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Removed => "removed",
            Self::RemovedByTags => "removed_by_tags",
            Self::PredictionUndone => "prediction_undone",
        }
    }
}

/// Why an ability instance was cancelled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CancelReason {
    /// The game cancelled it.
    Requested,
    /// Another ability cancelled it by tag.
    CancelledByTags,
    /// Cost or cooldown could not be committed.
    CommitFailed,
    /// The step target no longer exists.
    TargetLost,
    /// The native behaviour returned `Cancelled`.
    Behaviour,
    /// The prediction that activated it was undone.
    PredictionUndone,
    /// The ability was revoked.
    Revoked,
    /// The actor was removed.
    ActorRemoved,
    /// The runtime shut down.
    Shutdown,
}

impl CancelReason {
    /// Stable snake_case name, as reported to games.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::CancelledByTags => "cancelled_by_tags",
            Self::CommitFailed => "commit_failed",
            Self::TargetLost => "target_lost",
            Self::Behaviour => "behaviour",
            Self::PredictionUndone => "prediction_undone",
            Self::Revoked => "revoked",
            Self::ActorRemoved => "actor_removed",
            Self::Shutdown => "shutdown",
        }
    }
}

/// Lifecycle state of an ability instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The instance is running.
    Active,
    /// The instance finished normally.
    Ended,
    /// The instance was cancelled.
    Cancelled(CancelReason),
}

/// Everything observable that happened, in order. Drain with
/// [`AbilitySystem::drain_events`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum GameplayEvent {
    /// An ability instance started.
    AbilityActivated {
        /// Actor running the ability.
        actor: ActorId,
        /// Ability name.
        ability: String,
        /// The new instance.
        instance: InstanceId,
        /// Target of the activation.
        target: Option<ActorId>,
        /// Whether the activation carries a prediction key.
        predicted: bool,
    },
    /// An instance committed its cost and cooldown.
    AbilityCommitted {
        /// Actor running the ability.
        actor: ActorId,
        /// Ability name.
        ability: String,
        /// The instance.
        instance: InstanceId,
    },
    /// An instance finished normally.
    AbilityEnded {
        /// Actor that ran the ability.
        actor: ActorId,
        /// Ability name.
        ability: String,
        /// The instance.
        instance: InstanceId,
    },
    /// An instance was cancelled.
    AbilityCancelled {
        /// Actor that ran the ability.
        actor: ActorId,
        /// Ability name.
        ability: String,
        /// The instance.
        instance: InstanceId,
        /// Why it was cancelled.
        reason: CancelReason,
    },
    /// An activation or its initial commit was refused.
    AbilityFailed {
        /// Actor the activation was requested for.
        actor: ActorId,
        /// Ability name as requested.
        ability: String,
        /// The failing rule.
        reason: FailReason,
    },
    /// An effect was applied, stacked or executed.
    EffectApplied {
        /// Actor receiving the effect.
        target: ActorId,
        /// Actor that applied it.
        source: ActorId,
        /// Effect name.
        effect: String,
        /// `None` for an executed instant effect.
        handle: Option<EffectHandle>,
        /// Stack count after the application.
        stacks: u32,
        /// Whether the application carries a prediction key.
        predicted: bool,
    },
    /// An active effect was removed.
    EffectRemoved {
        /// Actor that held the effect.
        target: ActorId,
        /// Effect name.
        effect: String,
        /// The removed effect.
        handle: EffectHandle,
        /// Why it was removed.
        reason: RemoveReason,
    },
    /// The current value changed (bitwise).
    AttributeChanged {
        /// Actor whose attribute changed.
        actor: ActorId,
        /// Attribute name.
        attribute: String,
        /// Previous current value.
        old: f32,
        /// New current value.
        new: f32,
        /// Base value.
        base: f32,
    },
    /// An `emit_event` step.
    Custom {
        /// Actor the event is raised on.
        actor: ActorId,
        /// Event name.
        event: String,
        /// Event payload.
        payload: Value,
    },
}

/// Read-only view of an active effect.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EffectInfo {
    /// Handle of the effect.
    pub handle: EffectHandle,
    /// Effect name.
    pub effect: String,
    /// Actor that applied it.
    pub source: ActorId,
    /// Effect level.
    pub level: u32,
    /// Current stack count.
    pub stacks: u32,
    /// Seconds left; `None` for infinite effects.
    pub remaining: Option<f32>,
    /// Periodic executions so far.
    pub executions: u64,
    /// Whether ongoing requirements currently suppress it.
    pub inhibited: bool,
    /// Whether it awaits confirmation of a prediction.
    pub predicted: bool,
}

/// Initial state of an actor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ActorInit {
    /// Attribute set names, in evaluation order.
    pub sets: Vec<String>,
    /// Initial base values overriding the definitions.
    pub attributes: BTreeMap<String, f32>,
    /// Granted abilities and their levels.
    pub abilities: Vec<(String, u32)>,
    /// Loose tags.
    pub tags: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct ActiveEffect {
    pub(crate) handle: EffectHandle,
    pub(crate) def: usize,
    pub(crate) spec: EffectSpec,
    /// Final magnitudes fixed at application (snapshot captures, or every modifier of a
    /// predicted instant stand-in).
    pub(crate) captures: Vec<Option<f32>>,
    pub(crate) start: f64,
    pub(crate) duration: Option<f64>,
    pub(crate) anchor: f64,
    pub(crate) periods: u64,
    pub(crate) executions: u64,
    pub(crate) stacks: u32,
    pub(crate) inhibited: bool,
    pub(crate) predicted: Option<PredictionKey>,
    /// A predicted instant effect, held as a modifier on current values until confirmed.
    pub(crate) stand_in: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Slot {
    pub(crate) name: String,
    pub(crate) set: usize,
    pub(crate) index: usize,
    pub(crate) value: AttributeValue,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Actor {
    pub(crate) slots: Vec<Slot>,
    pub(crate) lookup: BTreeMap<String, usize>,
    pub(crate) loose: TagContainer,
    /// Loose + granted by effects + owned by active abilities.
    pub(crate) tags: TagContainer,
    /// Block tags of active abilities.
    pub(crate) blocked: TagContainer,
    pub(crate) effects: Vec<ActiveEffect>,
    pub(crate) granted: BTreeMap<String, u32>,
}

#[derive(Clone, Debug)]
pub(crate) struct Instance {
    pub(crate) actor: ActorId,
    pub(crate) def: usize,
    pub(crate) level: u32,
    pub(crate) source: ActorId,
    pub(crate) target: Option<ActorId>,
    pub(crate) key: Option<PredictionKey>,
    pub(crate) committed: bool,
    pub(crate) step: usize,
    pub(crate) wait: Option<f64>,
}

#[derive(Clone, Debug)]
pub(crate) enum JournalOp {
    Added {
        actor: ActorId,
        handle: EffectHandle,
    },
    Replaced {
        actor: ActorId,
        before: Box<ActiveEffect>,
    },
    Removed {
        actor: ActorId,
        effect: Box<ActiveEffect>,
    },
    Activated {
        instance: InstanceId,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct EndedNative {
    pub(crate) instance: InstanceId,
    pub(crate) actor: ActorId,
    pub(crate) def: usize,
    pub(crate) target: Option<ActorId>,
    pub(crate) cancelled: bool,
}

/// The whole ability-system state of a game.
///
/// ```
/// use engine_gameplay::ability::{AbilitySystem, ActorInit, Definitions};
///
/// let library = Definitions::from_json(
///     br#"{"version":1,"attribute_sets":[{"name":"Vitals","attributes":[
///         {"name":"Health","base":100,"min":0}]}]}"#,
/// )?;
/// let mut system = AbilitySystem::new(library);
/// let init = ActorInit {
///     sets: vec!["Vitals".into()],
///     ..ActorInit::default()
/// };
/// system.add_actor(1, &init)?;
/// assert_eq!(system.attribute(1, "Health").map(|v| v.current), Some(100.0));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug)]
pub struct AbilitySystem {
    pub(crate) library: Arc<Library>,
    pub(crate) actors: BTreeMap<ActorId, Actor>,
    pub(crate) instances: BTreeMap<InstanceId, Instance>,
    pub(crate) outcomes: VecDeque<(InstanceId, Outcome)>,
    pub(crate) journals: BTreeMap<PredictionKey, Vec<JournalOp>>,
    pub(crate) events: Vec<GameplayEvent>,
    pub(crate) ended_natives: Vec<EndedNative>,
    pub(crate) now: f64,
    next_handle: u64,
    pub(crate) next_instance: u64,
    dropped_events: u64,
}

fn clamp(v: f32, lo: Option<f32>, hi: Option<f32>) -> f32 {
    let v = lo.map_or(v, |lo| v.max(lo));
    hi.map_or(v, |hi| v.min(hi))
}

/// `base` after one modifier execution of `stacks` stacks: a stack of n behaves like n
/// separate applications.
pub(crate) fn execute_op(op: ModOp, base: f32, magnitude: f32, stacks: f32) -> f32 {
    match op {
        ModOp::Add => base + magnitude * stacks,
        ModOp::Multiply => base * (1.0 + (magnitude - 1.0) * stacks),
        ModOp::Divide => {
            let d = 1.0 + (magnitude - 1.0) * stacks;
            if d == 0.0 { base } else { base / d }
        }
        ModOp::Override => magnitude,
    }
}

impl AbilitySystem {
    /// A system with no actors, at time 0.
    #[must_use]
    pub fn new(library: Arc<Library>) -> Self {
        Self {
            library,
            actors: BTreeMap::new(),
            instances: BTreeMap::new(),
            outcomes: VecDeque::new(),
            journals: BTreeMap::new(),
            events: Vec::new(),
            ended_natives: Vec::new(),
            now: 0.0,
            next_handle: 1,
            next_instance: 1,
            dropped_events: 0,
        }
    }

    /// The shared definitions.
    pub fn library(&self) -> &Arc<Library> {
        &self.library
    }

    /// Seconds advanced by [`Self::tick_effects`].
    pub fn now(&self) -> f64 {
        self.now
    }

    pub(crate) fn push(&mut self, event: GameplayEvent) {
        if self.events.len() >= MAX_PENDING_EVENTS {
            self.events.remove(0);
            self.dropped_events += 1;
        }
        self.events.push(event);
    }

    /// Takes every event since the last drain, in order.
    pub fn drain_events(&mut self) -> Vec<GameplayEvent> {
        std::mem::take(&mut self.events)
    }

    /// Events dropped because nobody drained them.
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events
    }

    /// Prediction keys with side effects not yet committed or undone.
    pub fn pending_predictions(&self) -> usize {
        self.journals.len()
    }

    // ---------------------------------------------------------------- actors

    /// Adds an actor with its attribute sets, granted abilities and loose tags.
    ///
    /// # Errors
    /// Unknown names, an existing id, invalid tags or the actor limit.
    pub fn add_actor(&mut self, id: ActorId, init: &ActorInit) -> Result<(), ActorError> {
        if self.actors.contains_key(&id) {
            return Err(ActorError::AlreadyExists { actor: id });
        }
        if self.actors.len() >= MAX_ACTORS {
            return Err(ActorError::TooManyActors);
        }
        if init.tags.len() > MAX_LOOSE_TAGS {
            return Err(ActorError::TooManyTags);
        }
        let mut actor = self.new_actor(init)?;
        // Clamp initial bases in evaluation order.
        for i in 0..actor.slots.len() {
            let (lo, hi) = self.bounds(&actor, i, None);
            let v = clamp(actor.slots[i].value.base, lo, hi);
            actor.slots[i].value = AttributeValue {
                base: v,
                current: v,
            };
        }
        actor.tags = actor.loose.clone();
        self.actors.insert(id, actor);
        self.recompute(id, false);
        Ok(())
    }

    /// The unclamped actor `init` describes.
    fn new_actor(&self, init: &ActorInit) -> Result<Actor, ActorError> {
        let mut actor = Actor::default();
        for name in &init.sets {
            let (set, def) = self
                .library
                .set(name)
                .ok_or_else(|| ActorError::UnknownSet { name: name.clone() })?;
            if actor.slots.iter().any(|s| s.set == set) {
                return Err(ActorError::DuplicateSet { name: name.clone() });
            }
            for (index, attribute) in def.attributes.iter().enumerate() {
                actor
                    .lookup
                    .insert(attribute.name.clone(), actor.slots.len());
                actor.slots.push(Slot {
                    name: attribute.name.clone(),
                    set,
                    index,
                    value: AttributeValue {
                        base: attribute.base,
                        current: attribute.base,
                    },
                });
            }
        }
        for (name, value) in &init.attributes {
            let &i = actor
                .lookup
                .get(name)
                .ok_or_else(|| ActorError::UnknownAttribute { name: name.clone() })?;
            if !value.is_finite() {
                return Err(ActorError::NonFiniteAttribute { name: name.clone() });
            }
            actor.slots[i].value = AttributeValue {
                base: *value,
                current: *value,
            };
        }
        for (name, level) in &init.abilities {
            if self.library.ability(name).is_none() || *level == 0 {
                return Err(ActorError::UnknownAbility { name: name.clone() });
            }
            actor.granted.insert(name.clone(), *level);
        }
        for tag in &init.tags {
            if !valid_tag(tag) {
                return Err(ActorError::InvalidTag { tag: tag.clone() });
            }
            actor.loose.add(tag);
        }
        Ok(actor)
    }

    /// Removes an actor: its ability instances are cancelled, its effects dropped (no
    /// removal events).
    pub fn remove_actor(&mut self, id: ActorId) -> bool {
        let ids: Vec<InstanceId> = self
            .instances
            .iter()
            .filter(|(_, i)| i.actor == id)
            .map(|(k, _)| *k)
            .collect();
        for instance in ids {
            self.finish(instance, Outcome::Cancelled(CancelReason::ActorRemoved));
        }
        self.actors.remove(&id).is_some()
    }

    /// Whether the actor exists.
    pub fn has_actor(&self, id: ActorId) -> bool {
        self.actors.contains_key(&id)
    }

    /// Every actor id, in ascending order.
    pub fn actor_ids(&self) -> Vec<ActorId> {
        self.actors.keys().copied().collect()
    }

    // ------------------------------------------------------------ attributes

    /// The values of attribute `name`, or `None` for an unknown actor or attribute.
    pub fn attribute(&self, actor: ActorId, name: &str) -> Option<AttributeValue> {
        let actor = self.actors.get(&actor)?;
        actor.lookup.get(name).map(|&i| actor.slots[i].value)
    }

    /// Every attribute of the actor in evaluation order.
    pub fn attributes(&self, actor: ActorId) -> Vec<(String, AttributeValue)> {
        self.actors.get(&actor).map_or_else(Vec::new, |a| {
            a.slots.iter().map(|s| (s.name.clone(), s.value)).collect()
        })
    }

    /// Sets a base value (clamped) and re-aggregates; false for unknown names or a
    /// non-finite value.
    pub fn set_base(&mut self, actor: ActorId, name: &str, value: f32) -> bool {
        if !value.is_finite() {
            return false;
        }
        let Some(a) = self.actors.get(&actor) else {
            return false;
        };
        let Some(&i) = a.lookup.get(name) else {
            return false;
        };
        let (lo, hi) = self.bounds(a, i, None);
        let v = clamp(value, lo, hi);
        if let Some(a) = self.actors.get_mut(&actor) {
            a.slots[i].value.base = v;
        }
        self.recompute(actor, true);
        true
    }
}
