//! The bounded `progression` telemetry of the runtime snapshot.
use super::{Progression, STATUS_MAX_ENTITIES, STATUS_MAX_ITEMS, authored};
use bevy_ecs::prelude::*;
use engine_gameplay::quest::QuestState;
use serde::Serialize;
use std::collections::BTreeMap;

/// Telemetry for one inventory.
#[derive(Clone, Debug, Serialize)]
pub struct InventoryStatus {
    /// Authored entity id.
    pub entity: String,
    /// Number of slots.
    pub slots: usize,
    /// Occupied slots.
    pub used: usize,
    /// Total weight carried.
    pub weight: f32,
    /// Units per item, the first 16 items by id.
    pub items: BTreeMap<String, u32>,
    /// Worn item id per equipment slot.
    pub equipped: BTreeMap<String, String>,
}

/// Telemetry for one quest of a log.
#[derive(Clone, Debug, Serialize)]
pub struct QuestEntry {
    /// Quest id.
    pub quest: String,
    /// State of the quest as text.
    pub state: &'static str,
    /// Current stage, if any.
    pub stage: Option<String>,
    /// `[objective, value, target]` of the current stage.
    pub objectives: Vec<(String, u32, u32)>,
}

/// Telemetry for one quest log.
#[derive(Clone, Debug, Serialize)]
pub struct QuestLogStatus {
    /// Authored entity id.
    pub entity: String,
    /// The first 16 tracked quests by id.
    pub quests: Vec<QuestEntry>,
    /// The first 16 flags that are set.
    pub flags: Vec<String>,
}

/// Telemetry for one dialogue participant.
#[derive(Clone, Debug, Serialize)]
pub struct DialogueStatus {
    /// Authored id of the participant.
    pub npc: String,
    /// Authored id of the player in the running conversation.
    pub player: Option<String>,
    /// `idle`, `line`, `choice` or `over` (absent when no conversation runs).
    pub waiting: Option<&'static str>,
}

/// The `progression` entry of the runtime snapshot.
#[derive(Clone, Debug, Serialize)]
pub struct ProgressionStatus {
    /// The first [`STATUS_MAX_ENTITIES`] inventories by authored id.
    pub inventories: Vec<InventoryStatus>,
    /// The first [`STATUS_MAX_ENTITIES`] quest logs by authored id.
    pub quest_logs: Vec<QuestLogStatus>,
    /// The first [`STATUS_MAX_ENTITIES`] dialogue participants by authored id.
    pub dialogues: Vec<DialogueStatus>,
    /// Events lost to the per-tick bound, a refusing event queue or an unpublished output kind.
    pub dropped_events: u64,
    /// Quest rewards that could not be delivered.
    pub dropped_rewards: u64,
}

/// Bounded telemetry; `None` without any of the three components.
pub fn status(world: &World) -> Option<ProgressionStatus> {
    let p = world.get_resource::<Progression>()?;
    if p.inv.is_empty() && p.quests.is_empty() && p.convs.is_empty() {
        return None;
    }
    let by_name = |it: &mut dyn Iterator<Item = Entity>| -> Vec<(String, Entity)> {
        let mut named: Vec<(String, Entity)> = it
            .filter_map(|e| authored(world, e).map(|n| (n, e)))
            .collect();
        named.sort();
        named.truncate(STATUS_MAX_ENTITIES);
        named
    };
    let inventories = by_name(&mut p.inv.keys().copied())
        .into_iter()
        .map(|(entity, e)| {
            let s = &p.inv[&e];
            InventoryStatus {
                entity,
                slots: s.container.slots().len(),
                used: s.container.slots().iter().flatten().count(),
                weight: s.container.weight(&s.table),
                items: s
                    .container
                    .totals()
                    .into_iter()
                    .take(STATUS_MAX_ITEMS)
                    .collect(),
                equipped: s.equipment.worn().clone(),
            }
        })
        .collect();
    let quest_logs = by_name(&mut p.quests.keys().copied())
        .into_iter()
        .map(|(entity, e)| {
            let s = &p.quests[&e];
            QuestLogStatus {
                entity,
                quests: s
                    .log
                    .states()
                    .into_iter()
                    .take(STATUS_MAX_ITEMS)
                    .map(|(quest, state)| QuestEntry {
                        stage: s.log.stage(&s.table, &quest),
                        objectives: if state == QuestState::Active {
                            s.log.objectives(&s.table, &quest)
                        } else {
                            Vec::new()
                        },
                        state: state.as_str(),
                        quest,
                    })
                    .collect(),
                flags: s
                    .log
                    .flags()
                    .take(STATUS_MAX_ITEMS)
                    .map(str::to_owned)
                    .collect(),
            }
        })
        .collect();
    let dialogues = by_name(&mut p.convs.keys().copied())
        .into_iter()
        .map(|(npc, e)| {
            let s = &p.convs[&e];
            DialogueStatus {
                npc,
                player: s
                    .active
                    .as_ref()
                    .and_then(|(player, _)| authored(world, *player)),
                waiting: s.active.as_ref().map(|(_, c)| c.waiting_for()),
            }
        })
        .collect();
    Some(ProgressionStatus {
        inventories,
        quest_logs,
        dialogues,
        dropped_events: p.dropped_events,
        dropped_rewards: p.dropped_rewards,
    })
}
