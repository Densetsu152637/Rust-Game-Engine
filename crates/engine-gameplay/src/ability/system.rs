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
use engine_net_predict::PredictionKey;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

/// Opaque actor id (an entity's bits in `engine-project`).
pub type ActorId = u64;

pub const MAX_ACTORS: usize = 1024;
pub const MAX_EFFECTS_PER_ACTOR: usize = 64;
pub const MAX_INSTANCES_PER_ACTOR: usize = 8;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct EffectHandle(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct InstanceId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct AttributeValue {
    pub base: f32,
    pub current: f32,
}

/// An effect definition bound to a source and level, ready to apply.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectSpec {
    pub effect: String,
    pub level: u32,
    pub source: ActorId,
    /// Tags every side effect of the application with this prediction key.
    pub key: Option<PredictionKey>,
    pub(crate) def: usize,
    /// Final magnitudes captured from the source when the spec was made.
    pub(crate) source_captures: Vec<Option<f32>>,
}

/// Why an effect did not apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyFailure {
    UnknownEffect,
    UnknownActor,
    /// The target misses a required tag or holds a blocked one.
    ApplicationTags,
    /// The stack is full and the effect denies overflow.
    StackOverflow,
    /// The target holds [`MAX_EFFECTS_PER_ACTOR`] active effects.
    Capacity,
}

impl ApplyFailure {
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

/// Why an ability did not activate or commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailReason {
    UnknownActor,
    UnknownAbility,
    NotGranted,
    AlreadyActive,
    /// An active ability blocks abilities with this one's tags.
    Blocked,
    OwnerTags,
    SourceTags,
    TargetTags,
    NoTarget,
    Cooldown,
    Cost,
    /// The native behaviour is missing, failed to build or refused `can_activate`.
    Behaviour,
    Capacity,
}

impl FailReason {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoveReason {
    Expired,
    Removed,
    RemovedByTags,
    PredictionUndone,
}

impl RemoveReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Removed => "removed",
            Self::RemovedByTags => "removed_by_tags",
            Self::PredictionUndone => "prediction_undone",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReason {
    Requested,
    CancelledByTags,
    CommitFailed,
    TargetLost,
    Behaviour,
    PredictionUndone,
    Revoked,
    ActorRemoved,
    Shutdown,
}

impl CancelReason {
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
    Active,
    Ended,
    Cancelled(CancelReason),
}

/// Everything observable that happened, in order. Drain with
/// [`AbilitySystem::drain_events`].
#[derive(Clone, Debug, PartialEq)]
pub enum GameplayEvent {
    AbilityActivated {
        actor: ActorId,
        ability: String,
        instance: InstanceId,
        target: Option<ActorId>,
        predicted: bool,
    },
    AbilityCommitted {
        actor: ActorId,
        ability: String,
        instance: InstanceId,
    },
    AbilityEnded {
        actor: ActorId,
        ability: String,
        instance: InstanceId,
    },
    AbilityCancelled {
        actor: ActorId,
        ability: String,
        instance: InstanceId,
        reason: CancelReason,
    },
    AbilityFailed {
        actor: ActorId,
        ability: String,
        reason: FailReason,
    },
    EffectApplied {
        target: ActorId,
        source: ActorId,
        effect: String,
        /// `None` for an executed instant effect.
        handle: Option<EffectHandle>,
        stacks: u32,
        predicted: bool,
    },
    EffectRemoved {
        target: ActorId,
        effect: String,
        handle: EffectHandle,
        reason: RemoveReason,
    },
    /// The current value changed (bitwise).
    AttributeChanged {
        actor: ActorId,
        attribute: String,
        old: f32,
        new: f32,
        base: f32,
    },
    /// An `emit_event` step.
    Custom {
        actor: ActorId,
        event: String,
        payload: Value,
    },
}

/// Read-only view of an active effect.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EffectInfo {
    pub handle: EffectHandle,
    pub effect: String,
    pub source: ActorId,
    pub level: u32,
    pub stacks: u32,
    /// Seconds left; `None` for infinite effects.
    pub remaining: Option<f32>,
    pub executions: u64,
    pub inhibited: bool,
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
    pub fn add_actor(&mut self, id: ActorId, init: &ActorInit) -> Result<(), String> {
        if self.actors.contains_key(&id) {
            return Err(format!("actor {id} already exists"));
        }
        if self.actors.len() >= MAX_ACTORS {
            return Err(format!("at most {MAX_ACTORS} actors"));
        }
        if init.tags.len() > MAX_LOOSE_TAGS {
            return Err(format!("at most {MAX_LOOSE_TAGS} tags"));
        }
        let mut actor = Actor::default();
        for name in &init.sets {
            let (set, def) = self
                .library
                .set(name)
                .ok_or_else(|| format!("unknown attribute set {name:?}"))?;
            if actor.slots.iter().any(|s| s.set == set) {
                return Err(format!("attribute set {name:?} is listed twice"));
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
                .ok_or_else(|| format!("attribute {name:?} is not in the actor's sets"))?;
            if !value.is_finite() {
                return Err(format!("attribute {name:?} must be finite"));
            }
            actor.slots[i].value = AttributeValue {
                base: *value,
                current: *value,
            };
        }
        for (name, level) in &init.abilities {
            if self.library.ability(name).is_none() || *level == 0 {
                return Err(format!("unknown ability {name:?} or level 0"));
            }
            actor.granted.insert(name.clone(), *level);
        }
        for tag in &init.tags {
            if !valid_tag(tag) {
                return Err(format!("invalid tag {tag:?}"));
            }
            actor.loose.add(tag);
        }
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

    pub fn has_actor(&self, id: ActorId) -> bool {
        self.actors.contains_key(&id)
    }

    pub fn actor_ids(&self) -> Vec<ActorId> {
        self.actors.keys().copied().collect()
    }

    // ------------------------------------------------------------ attributes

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
