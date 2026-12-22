//! Keeps the service in line with the authored components and runs its per-tick step.
use super::{
    ConvState, DialogueParticipantComponent, EVENT_DIALOGUE_ADVANCE, EVENT_DIALOGUE_SELECT,
    EVENT_DIALOGUE_START, InvCtx, InventoryComponent, Progression, QuestLogComponent,
    QuestLogState, authored,
    dialogue::{converse, start_dialogue_in},
    flush,
    quests::quest_events,
    with_prog,
};
use crate::{
    Result, events::DeliveredEvents, gameplay::load_definitions, runtime::ProjectResource,
};
use bevy_ecs::prelude::*;
use engine_gameplay::quest::{QuestLog, QuestTable};
use engine_project_core::gameplay::progression::component::{
    build_inventory, compile_dialogue, invalid,
};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

fn library(
    world: &World,
    p: &mut Progression,
    id: &str,
) -> Result<Arc<engine_gameplay::ability::Library>> {
    if let Some(lib) = p.libraries.get(id) {
        return Ok(lib.clone());
    }
    let project = world.resource::<ProjectResource>().0.clone();
    let lib = load_definitions(&project, id)?;
    p.libraries.insert(id.to_owned(), lib.clone());
    Ok(lib)
}

fn sync(world: &mut World, p: &mut Progression) -> Result<()> {
    let project = world.resource::<ProjectResource>().0.clone();
    let name = |world: &World, e: Entity| authored(world, e).unwrap_or_default();

    let configs: BTreeMap<Entity, InventoryComponent> = world
        .query::<(Entity, &InventoryComponent)>()
        .iter(world)
        .map(|(e, c)| (e, c.clone()))
        .collect();
    let stale: Vec<Entity> = p
        .inv
        .iter()
        .filter(|(e, s)| configs.get(e) != Some(&s.config))
        .map(|(e, _)| *e)
        .collect();
    for entity in stale {
        if let Some(state) = p.inv.remove(&entity) {
            for (_, handle) in state.effects {
                let _ = crate::gameplay::remove_effect(world, entity, handle);
            }
        }
    }
    for (entity, config) in configs {
        if let std::collections::btree_map::Entry::Vacant(slot) = p.inv.entry(entity) {
            slot.insert(build_inventory(&project, &name(world, entity), &config)?);
        }
    }

    let configs: BTreeMap<Entity, QuestLogComponent> = world
        .query::<(Entity, &QuestLogComponent)>()
        .iter(world)
        .map(|(e, c)| (e, c.clone()))
        .collect();
    p.quests.retain(|e, s| configs.get(e) == Some(&s.config));
    for (entity, config) in configs {
        if p.quests.contains_key(&entity) {
            continue;
        }
        let label = name(world, entity);
        if config.definitions.is_empty() {
            return Err(invalid(&label, "definitions must name a gameplay asset"));
        }
        let lib = library(world, p, &config.definitions)?;
        let table = Arc::new(QuestTable::new(&lib.definitions().quests));
        let listened = table
            .listened_events()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut state = QuestLogState {
            config: config.clone(),
            table,
            listened,
            log: QuestLog::default(),
        };
        let mut events = Vec::new();
        {
            let ctx = InvCtx(p.inv.get(&entity).map(|i| &i.container));
            for flag in &config.flags {
                events.extend(state.log.set_flag(&state.table, flag, &ctx));
            }
            for quest in &config.start {
                events.extend(state.log.start(&state.table, quest, &ctx).map_err(|e| {
                    invalid(&label, format!("start quest {quest:?}: {}", e.code()))
                })?);
            }
        }
        p.quests.insert(entity, state);
        quest_events(world, p, entity, events, 0);
    }

    let configs: BTreeMap<Entity, DialogueParticipantComponent> = world
        .query::<(Entity, &DialogueParticipantComponent)>()
        .iter(world)
        .map(|(e, c)| (e, c.clone()))
        .collect();
    p.convs.retain(|e, s| configs.get(e) == Some(&s.config));
    for (entity, config) in configs {
        if p.convs.contains_key(&entity) {
            continue;
        }
        let dialogue = compile_dialogue(&project, &config.graph)?;
        p.convs.insert(
            entity,
            ConvState {
                config,
                dialogue: Arc::new(dialogue),
                active: None,
            },
        );
    }
    flush(world, p);
    Ok(())
}

/// Syncs components, then feeds this tick's delivered events to quests and dialogue
/// inputs. Runs once per tick before the trees.
///
/// # Errors
/// `progression.component.invalid` for an inventory or quest log that does not fit its
/// definitions, and the errors of loading the `gameplay` asset or compiling a `dialogue`
/// graph. A world without the service is `Ok`.
///
/// # Panics
/// If the service exists in a world without a `ProjectResource`; a project runtime
/// always has one.
pub fn step(world: &mut World, _dt: f32) -> Result<()> {
    with_prog(world, |world, p| -> Result<()> {
        p.emitted = 0;
        sync(world, p)?;
        if p.quests.is_empty() && p.convs.is_empty() {
            return Ok(());
        }
        let delivered: Vec<(String, Option<Entity>, Option<Entity>, Value)> = world
            .get_resource::<DeliveredEvents>()
            .map(|d| {
                d.0.iter()
                    .map(|e| (e.name.clone(), e.source, e.target, e.payload.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for (name, source, target, payload) in delivered {
            match name.as_str() {
                EVENT_DIALOGUE_START => {
                    if let (Some(npc), Some(player)) = (target, source) {
                        let _ = start_dialogue_in(world, p, npc, player);
                    }
                }
                EVENT_DIALOGUE_ADVANCE => {
                    if let Some(npc) = target {
                        let _ = converse(world, p, npc, |c, host| c.advance(host));
                    }
                }
                EVENT_DIALOGUE_SELECT => {
                    if let Some(npc) = target {
                        let index = payload
                            .get("index")
                            .and_then(Value::as_u64)
                            .unwrap_or(u64::MAX);
                        let _ = converse(world, p, npc, |c, host| c.select(index as usize, host));
                    }
                }
                _ => {}
            }
            let owners: Vec<Entity> = p
                .quests
                .iter()
                .filter(|(e, s)| s.listened.contains(&name) && target.is_none_or(|t| t == **e))
                .map(|(e, _)| *e)
                .collect();
            for entity in owners {
                let events = {
                    let Progression { inv, quests, .. } = &mut *p;
                    #[allow(clippy::expect_used)] // Invariant: `owners` was filtered from `quests`.
                    let state = quests.get_mut(&entity).expect("listed");
                    let ctx = InvCtx(inv.get(&entity).map(|i| &i.container));
                    state.log.on_event(&state.table, &name, &payload, &ctx)
                };
                quest_events(world, p, entity, events, 0);
            }
        }
        flush(world, p);
        Ok(())
    })
    .transpose()?;
    Ok(())
}

/// Releases equip effects without events; called when the runtime stops.
pub fn shutdown(world: &mut World) {
    with_prog(world, |w, p| {
        for (entity, state) in &mut p.inv {
            for (_, handle) in std::mem::take(&mut state.effects) {
                let _ = crate::gameplay::remove_effect(w, *entity, handle);
            }
        }
        p.outbox.clear();
    });
}

/// Brings the service in line with the world (runtime start, scene transitions).
///
/// # Errors
/// `progression.component.invalid` for an inventory or quest log that does not fit its
/// definitions, and the errors of loading the `gameplay` asset or compiling a `dialogue`
/// graph. A world without the service is `Ok`.
///
/// # Panics
/// If the service exists in a world without a `ProjectResource`; a project runtime
/// always has one.
pub fn prepare(world: &mut World) -> Result<()> {
    with_prog(world, |world, p| {
        p.emitted = 0;
        sync(world, p)
    })
    .transpose()?;
    Ok(())
}
