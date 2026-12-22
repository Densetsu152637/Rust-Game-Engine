//! Inventory operations: the item natives and the events they emit.
use super::{
    EVENT_CHANGED, EVENT_EQUIPPED, EVENT_FULL, EVENT_UNEQUIPPED, InvCtx, Outcome, Progression,
    ProgressionError, authored, push, quests::quest_events, run,
};
use bevy_ecs::prelude::*;
use engine_gameplay::inventory::{InventoryError, transfer};
use serde_json::json;

fn changed(
    world: &World,
    p: &mut Progression,
    entity: Entity,
    deltas: &[engine_gameplay::inventory::Delta],
) {
    for delta in deltas {
        let total = p
            .inv
            .get(&entity)
            .map_or(0, |s| s.container.count(&delta.item));
        push(
            p,
            EVENT_CHANGED,
            None,
            entity,
            json!({"item":delta.item,"delta":delta.delta,"count":total,
                "entity":authored(world, entity)}),
        );
    }
}

fn full(p: &mut Progression, entity: Entity, item: &str, count: u32, error: InventoryError) {
    push(
        p,
        EVENT_FULL,
        None,
        entity,
        json!({"item":item,"count":count,"reason":error.code()}),
    );
}

/// Re-checks the quest objectives that look at the inventory.
fn after_inventory(world: &mut World, p: &mut Progression, entity: Entity, depth: usize) {
    let events = {
        let Progression { inv, quests, .. } = p;
        let Some(quest) = quests.get_mut(&entity) else {
            return;
        };
        let ctx = InvCtx(inv.get(&entity).map(|i| &i.container));
        quest.log.refresh(&quest.table, &ctx)
    };
    quest_events(world, p, entity, events, depth);
}

pub(super) fn inv_add(
    world: &mut World,
    p: &mut Progression,
    entity: Entity,
    item: &str,
    count: u32,
    depth: usize,
) -> Outcome<()> {
    let state = p
        .inv
        .get_mut(&entity)
        .ok_or(ProgressionError::NoInventory)?;
    match state.container.add(&state.table, item, count) {
        Ok(deltas) => {
            changed(world, p, entity, &deltas);
            after_inventory(world, p, entity, depth);
            Ok(())
        }
        Err(error) => {
            if matches!(error, InventoryError::Full | InventoryError::Overweight) {
                full(p, entity, item, count, error);
            }
            Err(error.into())
        }
    }
}

/// Adds items (stacking first). A refusal leaves the inventory unchanged; a full or
/// overweight inventory also emits `inventory.full`.
///
/// # Errors
/// [`ProgressionError::Unavailable`] without a project runtime,
/// [`ProgressionError::NoInventory`], or [`ProgressionError::Inventory`] with the pure
/// operation's error.
pub fn add_item(world: &mut World, entity: Entity, item: &str, count: u32) -> Outcome<()> {
    run(world, |w, p| inv_add(w, p, entity, item, count, 0))
}

/// Removes items (highest slot first).
///
/// # Errors
/// As [`add_item`].
pub fn remove_item(world: &mut World, entity: Entity, item: &str, count: u32) -> Outcome<()> {
    run(world, |w, p| {
        let state = p
            .inv
            .get_mut(&entity)
            .ok_or(ProgressionError::NoInventory)?;
        let deltas = state.container.remove(item, count)?;
        changed(w, p, entity, &deltas);
        after_inventory(w, p, entity, 0);
        Ok(())
    })
}

/// Moves (or merges, or swaps) a stack inside one inventory.
///
/// # Errors
/// As [`add_item`].
pub fn move_item(
    world: &mut World,
    entity: Entity,
    from: usize,
    to: usize,
    count: Option<u32>,
) -> Outcome<()> {
    run(world, |_, p| {
        let state = p
            .inv
            .get_mut(&entity)
            .ok_or(ProgressionError::NoInventory)?;
        state.container.move_stack(&state.table, from, to, count)?;
        Ok(())
    })
}

/// Splits `count` units off a stack into the first empty slot; returns that slot.
///
/// # Errors
/// As [`add_item`].
pub fn split_item(world: &mut World, entity: Entity, from: usize, count: u32) -> Outcome<usize> {
    run(world, |_, p| {
        let state = p
            .inv
            .get_mut(&entity)
            .ok_or(ProgressionError::NoInventory)?;
        Ok(state.container.split(from, count)?)
    })
}

/// Moves items between two entities' inventories, atomically.
///
/// # Errors
/// As [`add_item`]; `from == to` is an inventory mismatch. Neither inventory changes on
/// error.
///
/// # Panics
/// Only if an inventory read just before were missing, a programming error.
#[allow(clippy::expect_used)] // Invariant: both inventories were read just above.
pub fn transfer_item(
    world: &mut World,
    from: Entity,
    to: Entity,
    item: &str,
    count: u32,
) -> Outcome<()> {
    run(world, |w, p| {
        if from == to {
            return Err(InventoryError::Mismatch.into());
        }
        let table = p
            .inv
            .get(&from)
            .ok_or(ProgressionError::NoInventory)?
            .table
            .clone();
        let mut source = p
            .inv
            .get(&from)
            .ok_or(ProgressionError::NoInventory)?
            .container
            .clone();
        let mut destination = p
            .inv
            .get(&to)
            .ok_or(ProgressionError::NoInventory)?
            .container
            .clone();
        match transfer(&table, &mut source, &mut destination, item, count) {
            Ok(_) => {
                p.inv.get_mut(&from).expect("checked").container = source;
                p.inv.get_mut(&to).expect("checked").container = destination;
                for (entity, delta) in [(from, -i64::from(count)), (to, i64::from(count))] {
                    changed(
                        w,
                        p,
                        entity,
                        &[engine_gameplay::inventory::Delta {
                            item: item.to_owned(),
                            delta,
                        }],
                    );
                    after_inventory(w, p, entity, 0);
                }
                Ok(())
            }
            Err(error) => {
                if matches!(error, InventoryError::Full | InventoryError::Overweight) {
                    full(p, to, item, count, error);
                }
                Err(error.into())
            }
        }
    })
}

/// Wears one unit of the item in inventory slot `from` in equipment slot `slot`. When the
/// item has an `equip_effect` and an ability system runs, the effect is applied to the
/// entity until the item is taken off.
///
/// # Errors
/// As [`add_item`].
///
/// # Panics
/// Only if the inventory just changed were missing, a programming error.
#[allow(clippy::expect_used)] // Invariant: the inventory was borrowed just above.
pub fn equip_item(world: &mut World, entity: Entity, from: usize, slot: &str) -> Outcome<()> {
    run(world, |w, p| {
        let state = p
            .inv
            .get_mut(&entity)
            .ok_or(ProgressionError::NoInventory)?;
        let item = state
            .equipment
            .equip(&state.table, &mut state.container, from, slot)?;
        let effect = state.table.get(&item).and_then(|d| d.equip_effect.clone());
        let mut handle = None;
        if let Some(effect) = effect
            && let Ok(Ok(Some(h))) = crate::gameplay::apply_effect(w, entity, entity, &effect, 1)
        {
            handle = Some(h);
        }
        if let Some(h) = handle {
            p.inv
                .get_mut(&entity)
                .expect("present")
                .effects
                .insert(slot.to_owned(), h);
        }
        push(
            p,
            EVENT_EQUIPPED,
            None,
            entity,
            json!({"slot":slot,"item":item}),
        );
        changed(
            w,
            p,
            entity,
            &[engine_gameplay::inventory::Delta { item, delta: -1 }],
        );
        after_inventory(w, p, entity, 0);
        Ok(())
    })
}

/// Takes the item off and returns it to the inventory (removing its equip effect).
///
/// # Errors
/// As [`add_item`]; a full inventory keeps the item worn.
pub fn unequip_item(world: &mut World, entity: Entity, slot: &str) -> Outcome<()> {
    run(world, |w, p| {
        let state = p
            .inv
            .get_mut(&entity)
            .ok_or(ProgressionError::NoInventory)?;
        let item = state
            .equipment
            .unequip(&state.table, &mut state.container, slot)?;
        if let Some(handle) = state.effects.remove(slot) {
            let _ = crate::gameplay::remove_effect(w, entity, handle);
        }
        push(
            p,
            EVENT_UNEQUIPPED,
            None,
            entity,
            json!({"slot":slot,"item":item}),
        );
        changed(
            w,
            p,
            entity,
            &[engine_gameplay::inventory::Delta { item, delta: 1 }],
        );
        after_inventory(w, p, entity, 0);
        Ok(())
    })
}

/// Units of `item` the entity holds (0 without an inventory).
pub fn item_count(world: &World, entity: Entity, item: &str) -> u32 {
    world
        .get_resource::<Progression>()
        .and_then(|p| p.inv.get(&entity))
        .map_or(0, |s| s.container.count(item))
}

/// The item in inventory slot `slot`.
pub fn slot_item(world: &World, entity: Entity, slot: usize) -> Option<String> {
    world
        .get_resource::<Progression>()?
        .inv
        .get(&entity)?
        .container
        .slot(slot)
        .map(|s| s.item.clone())
}

/// The item worn in an equipment slot.
pub fn equipped_item(world: &World, entity: Entity, slot: &str) -> Option<String> {
    world
        .get_resource::<Progression>()?
        .inv
        .get(&entity)?
        .equipment
        .worn()
        .get(slot)
        .cloned()
}
