//! Inventories, quests and dialogue in the runtime.
//!
//! * `engine.Inventory` ([`InventoryComponent`]): a slot container with weight limit,
//!   initial items and tag-gated equipment slots. Items come from the `gameplay` asset
//!   (`items`); equipping an item with an `equip_effect` applies that ability-system
//!   effect to the entity while it is worn (when an `engine.AbilitySystem` runs).
//! * `engine.QuestLog` ([`QuestLogComponent`]): the entity's quest progress, fed by engine
//!   events, flags and its inventory. Quests come from the same asset (`quests`).
//! * `engine.DialogueParticipant` ([`DialogueParticipantComponent`]): an NPC with a
//!   `dialogue` graph asset; a conversation is between the NPC and a player entity whose
//!   quest log and inventory the conversation tests and changes.
//! * Events `inventory.changed`, `inventory.full`, `inventory.equipped`,
//!   `inventory.unequipped`, `quest.started`, `quest.objective_progressed`,
//!   `quest.stage_advanced`, `quest.completed`, `quest.failed`, `dialogue.line`,
//!   `dialogue.choices`, `dialogue.ended`; and the inputs `dialogue.start`,
//!   `dialogue.advance`, `dialogue.select`.
//!
//! See `docs/gameplay-inventory-quests-dialogue.md`.
mod dialogue;
mod inventory;
mod lifecycle;
mod quests;
mod telemetry;

use crate::{EngineEvent, Result, runtime::AuthoredId};
use bevy_ecs::prelude::*;
use engine_core::EngineApp;
use engine_gameplay::{
    dialogue::{Conversation, Dialogue, DialogueError},
    inventory::{Container, InventoryError},
    quest::{QuestContext, QuestError, QuestLog, QuestTable},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub use dialogue::{advance_dialogue, end_dialogue, select_choice, start_dialogue};
use engine_project_core::gameplay::progression::component::InvState;
pub use engine_project_core::gameplay::progression::{
    DIALOGUE_PARTICIPANT, DialogueParticipantComponent, INVENTORY, InitialItem, InventoryComponent,
    QUEST_LOG, QuestLogComponent, descriptors, validate_scene,
};
pub use inventory::{
    add_item, equip_item, equipped_item, item_count, move_item, remove_item, slot_item, split_item,
    transfer_item, unequip_item,
};
pub use lifecycle::{prepare, shutdown, step};
pub use quests::{
    abandon_quest, fail_quest, quest_objectives, quest_state, set_quest_flag, start_quest,
};
pub use telemetry::{
    DialogueStatus, InventoryStatus, ProgressionStatus, QuestEntry, QuestLogStatus, status,
};

/// Engine events one tick may emit from this service; the rest are dropped and counted.
pub const MAX_EVENTS_PER_TICK: usize = 256;
/// Entities listed per kind in telemetry.
pub const STATUS_MAX_ENTITIES: usize = 16;
const STATUS_MAX_ITEMS: usize = 16;
/// Nested quest completions (a reward completing another quest) are followed this deep.
const MAX_CHAIN: usize = 8;

/// Emitted when the count of an item in an inventory changes.
pub const EVENT_CHANGED: &str = "inventory.changed";
/// Emitted when a full or overweight inventory refuses items.
pub const EVENT_FULL: &str = "inventory.full";
/// Emitted when an item is equipped.
pub const EVENT_EQUIPPED: &str = "inventory.equipped";
/// Emitted when an item is taken off.
pub const EVENT_UNEQUIPPED: &str = "inventory.unequipped";
/// Emitted when a quest starts.
pub const EVENT_QUEST_STARTED: &str = "quest.started";
/// Emitted when a quest objective progresses.
pub const EVENT_QUEST_PROGRESSED: &str = "quest.objective_progressed";
/// Emitted when a quest advances a stage.
pub const EVENT_QUEST_STAGE: &str = "quest.stage_advanced";
/// Emitted when a quest completes.
pub const EVENT_QUEST_COMPLETED: &str = "quest.completed";
/// Emitted when a quest fails.
pub const EVENT_QUEST_FAILED: &str = "quest.failed";
/// Emitted when a conversation says a line.
pub const EVENT_DIALOGUE_LINE: &str = "dialogue.line";
/// Emitted when a conversation offers choices.
pub const EVENT_DIALOGUE_CHOICES: &str = "dialogue.choices";
/// Emitted when a conversation ends.
pub const EVENT_DIALOGUE_ENDED: &str = "dialogue.ended";
/// Input: starts a conversation between the target NPC and the source player.
pub const EVENT_DIALOGUE_START: &str = "dialogue.start";
/// Input: continues the target NPC's conversation after a line.
pub const EVENT_DIALOGUE_ADVANCE: &str = "dialogue.advance";
/// Input: picks the option `index` of the target NPC's conversation.
pub const EVENT_DIALOGUE_SELECT: &str = "dialogue.select";

/// Why an inventory, quest or dialogue call was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProgressionError {
    /// No project runtime.
    Unavailable,
    /// The entity has no inventory.
    NoInventory,
    /// The entity has no quest log.
    NoQuestLog,
    /// The entity is no dialogue participant, or no conversation is running.
    NoConversation,
    /// The inventory operation was refused.
    Inventory(InventoryError),
    /// The quest operation was refused.
    Quest(QuestError),
    /// The conversation refused the call.
    Dialogue(DialogueError),
}

impl ProgressionError {
    /// The stable code of the refusal.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unavailable => "progression.unavailable",
            Self::NoInventory => "progression.no_inventory",
            Self::NoQuestLog => "progression.no_quest_log",
            Self::NoConversation => "progression.no_conversation",
            Self::Inventory(e) => e.code(),
            Self::Quest(e) => e.code(),
            Self::Dialogue(e) => e.code(),
        }
    }
}

impl std::fmt::Display for ProgressionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for ProgressionError {}

impl From<InventoryError> for ProgressionError {
    fn from(e: InventoryError) -> Self {
        Self::Inventory(e)
    }
}
impl From<QuestError> for ProgressionError {
    fn from(e: QuestError) -> Self {
        Self::Quest(e)
    }
}
impl From<DialogueError> for ProgressionError {
    fn from(e: DialogueError) -> Self {
        Self::Dialogue(e)
    }
}

type Outcome<T> = std::result::Result<T, ProgressionError>;

struct QuestLogState {
    config: QuestLogComponent,
    table: Arc<QuestTable>,
    listened: BTreeSet<String>,
    log: QuestLog,
}

struct ConvState {
    config: DialogueParticipantComponent,
    dialogue: Arc<Dialogue>,
    active: Option<(Entity, Conversation)>,
}

/// The progression service.
#[derive(Resource, Default)]
pub struct Progression {
    inv: BTreeMap<Entity, InvState>,
    quests: BTreeMap<Entity, QuestLogState>,
    convs: BTreeMap<Entity, ConvState>,
    libraries: BTreeMap<String, Arc<engine_gameplay::ability::Library>>,
    outbox: Vec<EngineEvent>,
    emitted: usize,
    dropped_events: u64,
    dropped_rewards: u64,
}

pub(crate) fn register(app: &mut EngineApp) -> Result<()> {
    crate::register_component::<InventoryComponent>(app, INVENTORY, 1)?;
    crate::register_component::<QuestLogComponent>(app, QUEST_LOG, 1)?;
    crate::register_component::<DialogueParticipantComponent>(app, DIALOGUE_PARTICIPANT, 1)?;
    app.world_mut().insert_resource(Progression::default());
    Ok(())
}

fn with_prog<T>(
    world: &mut World,
    run: impl FnOnce(&mut World, &mut Progression) -> T,
) -> Option<T> {
    let mut service = world.remove_resource::<Progression>()?;
    let out = run(world, &mut service);
    world.insert_resource(service);
    Some(out)
}

fn authored(world: &World, entity: Entity) -> Option<String> {
    world.get_entity(entity).ok()?;
    Some(
        world
            .get::<AuthoredId>(entity)
            .map_or_else(|| format!("entity:{}", entity.to_bits()), |a| a.id.clone()),
    )
}

fn push(p: &mut Progression, name: &str, source: Option<Entity>, target: Entity, payload: Value) {
    p.outbox.push(EngineEvent {
        name: name.to_owned(),
        source,
        target: Some(target),
        payload,
    });
}

/// Emits the queued events (bounded per tick, dropped when the queue is full).
fn flush(world: &mut World, p: &mut Progression) {
    let queued = std::mem::take(&mut p.outbox);
    let room = MAX_EVENTS_PER_TICK.saturating_sub(p.emitted);
    let mut out: Vec<EngineEvent> = queued
        .into_iter()
        .filter(|e| e.target.is_none_or(|t| world.get_entity(t).is_ok()))
        .collect();
    if out.len() > room {
        p.dropped_events += (out.len() - room) as u64;
        out.truncate(room);
    }
    p.emitted += out.len();
    let count = out.len() as u64;
    if count > 0 && crate::emit_events(world, out).is_err() {
        p.dropped_events += count;
    }
}

struct InvCtx<'a>(Option<&'a Container>);
impl QuestContext for InvCtx<'_> {
    fn has_item(&self, item: &str, count: u32) -> bool {
        self.0.is_some_and(|c| c.has(item, count))
    }
}

fn run<T>(
    world: &mut World,
    f: impl FnOnce(&mut World, &mut Progression) -> Outcome<T>,
) -> Outcome<T> {
    let result = with_prog(world, |w, p| {
        let out = f(w, p);
        flush(w, p);
        out
    });
    result.unwrap_or(Err(ProgressionError::Unavailable))
}
