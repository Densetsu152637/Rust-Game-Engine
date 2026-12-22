//! Quest operations: the quest natives, and quest events turned into engine events and rewards.
use super::{
    EVENT_QUEST_COMPLETED, EVENT_QUEST_FAILED, EVENT_QUEST_PROGRESSED, EVENT_QUEST_STAGE,
    EVENT_QUEST_STARTED, InvCtx, MAX_CHAIN, Outcome, Progression, ProgressionError,
    inventory::inv_add, push, run,
};
use bevy_ecs::prelude::*;
use engine_gameplay::quest::{QuestEvent, QuestState};
use serde_json::json;

/// Turns quest events into engine events and delivers completion rewards.
pub(super) fn quest_events(
    world: &mut World,
    p: &mut Progression,
    entity: Entity,
    events: Vec<QuestEvent>,
    depth: usize,
) {
    for event in events {
        match event {
            QuestEvent::Started { quest } => {
                push(p, EVENT_QUEST_STARTED, None, entity, json!({"quest":quest}));
            }
            QuestEvent::ObjectiveProgressed {
                quest,
                objective,
                value,
                target,
            } => push(
                p,
                EVENT_QUEST_PROGRESSED,
                None,
                entity,
                json!({"quest":quest,"objective":objective,"value":value,"target":target}),
            ),
            QuestEvent::StageAdvanced { quest, stage } => {
                push(
                    p,
                    EVENT_QUEST_STAGE,
                    None,
                    entity,
                    json!({"quest":quest,"stage":stage}),
                );
            }
            QuestEvent::Failed { quest } => {
                push(p, EVENT_QUEST_FAILED, None, entity, json!({"quest":quest}));
            }
            QuestEvent::Completed { quest, rewards } => {
                push(
                    p,
                    EVENT_QUEST_COMPLETED,
                    None,
                    entity,
                    json!({"quest":quest}),
                );
                if depth >= MAX_CHAIN {
                    p.dropped_rewards += 1;
                    continue;
                }
                for reward in &rewards.items {
                    if inv_add(world, p, entity, &reward.item, reward.count, depth + 1).is_err() {
                        p.dropped_rewards += 1;
                    }
                }
                if let Some(effect) = &rewards.effect {
                    let _ = crate::gameplay::apply_effect(world, entity, entity, effect, 1);
                }
                if let Some(event) = &rewards.event {
                    push(p, &event.name, None, entity, event.payload.clone());
                }
            }
            // An event kind this version does not publish.
            _ => p.dropped_events += 1,
        }
    }
}

/// Starts a quest of the entity.
///
/// # Errors
/// [`ProgressionError::Unavailable`] without a project runtime,
/// [`ProgressionError::NoQuestLog`], or [`ProgressionError::Quest`].
pub fn start_quest(world: &mut World, entity: Entity, quest: &str) -> Outcome<()> {
    run(world, |w, p| start_quest_in(w, p, entity, quest))
}

pub(super) fn start_quest_in(
    world: &mut World,
    p: &mut Progression,
    entity: Entity,
    quest: &str,
) -> Outcome<()> {
    let events = {
        let Progression { inv, quests, .. } = p;
        let state = quests
            .get_mut(&entity)
            .ok_or(ProgressionError::NoQuestLog)?;
        let ctx = InvCtx(inv.get(&entity).map(|i| &i.container));
        state.log.start(&state.table, quest, &ctx)?
    };
    quest_events(world, p, entity, events, 0);
    Ok(())
}

/// Drops an active quest's progress.
///
/// # Errors
/// [`ProgressionError::Unavailable`] without a project runtime, or
/// [`ProgressionError::NoQuestLog`].
pub fn abandon_quest(world: &mut World, entity: Entity, quest: &str) -> Outcome<bool> {
    run(world, |_, p| {
        Ok(p.quests
            .get_mut(&entity)
            .ok_or(ProgressionError::NoQuestLog)?
            .log
            .abandon(quest))
    })
}

/// Fails an active quest.
///
/// # Errors
/// [`ProgressionError::Unavailable`] without a project runtime, or
/// [`ProgressionError::NoQuestLog`].
pub fn fail_quest(world: &mut World, entity: Entity, quest: &str) -> Outcome<()> {
    run(world, |w, p| {
        let events = p
            .quests
            .get_mut(&entity)
            .ok_or(ProgressionError::NoQuestLog)?
            .log
            .fail(quest);
        quest_events(w, p, entity, events, 0);
        Ok(())
    })
}

/// Sets a quest flag (flag objectives complete).
///
/// # Errors
/// [`ProgressionError::Unavailable`] without a project runtime, or
/// [`ProgressionError::NoQuestLog`].
pub fn set_quest_flag(world: &mut World, entity: Entity, flag: &str) -> Outcome<()> {
    run(world, |w, p| {
        let events = {
            let Progression { inv, quests, .. } = p;
            let state = quests
                .get_mut(&entity)
                .ok_or(ProgressionError::NoQuestLog)?;
            let ctx = InvCtx(inv.get(&entity).map(|i| &i.container));
            state.log.set_flag(&state.table, flag, &ctx)
        };
        quest_events(w, p, entity, events, 0);
        Ok(())
    })
}

/// State of a quest (`Inactive` without a log).
pub fn quest_state(world: &World, entity: Entity, quest: &str) -> QuestState {
    world
        .get_resource::<Progression>()
        .and_then(|p| p.quests.get(&entity))
        .map_or(QuestState::Inactive, |s| s.log.state(quest))
}

/// `(objective, value, target)` of an active quest's current stage.
pub fn quest_objectives(world: &World, entity: Entity, quest: &str) -> Vec<(String, u32, u32)> {
    world
        .get_resource::<Progression>()
        .and_then(|p| p.quests.get(&entity))
        .map_or_else(Vec::new, |s| s.log.objectives(&s.table, quest))
}
