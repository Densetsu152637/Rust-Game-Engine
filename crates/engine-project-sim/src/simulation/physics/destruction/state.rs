//! Bookkeeping of [`DestructionState`]: the pre-fracture cache, refusals, debris ageing and
//! pooling, and the contact loads that trigger a fracture.
use super::{
    Cached, Destructible3D, DestructionState, Event, Fractured, RecyclePolicy, Refusal,
    SLEEP_GRACE, ThresholdMode, Trigger,
};
use crate::runtime::EntityLookup;
use crate::simulation::physics::{Bodies, PhysicsBody3D, Worlds};
use bevy_ecs::prelude::*;
use glam::Vec3;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::PoisonError;

impl DestructionState {
    pub(super) fn cache(&self) -> std::sync::MutexGuard<'_, BTreeMap<Entity, Cached>> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub(super) fn fresh(
        &self,
        entity: Entity,
        config: &Destructible3D,
        body: &PhysicsBody3D,
        scale: Vec3,
    ) -> bool {
        self.cache()
            .get(&entity)
            .is_some_and(|c| c.config == *config && c.body == *body && c.scale == scale)
    }
    pub(super) fn debris_in(&self, pool: &str) -> usize {
        self.debris.values().filter(|d| d.pool == pool).count()
    }
    /// Records why an impact-triggered fracture of `entity` was refused and reports it once;
    /// the trigger stays off until the component or the body changes.
    pub(super) fn refuse(
        &mut self,
        world: &World,
        bodies: &Bodies,
        entity: Entity,
        error: &crate::Error,
        events: &mut Vec<Event>,
    ) {
        let (Some(config), Some(record)) = (
            world.get::<Destructible3D>(entity),
            bodies.three.get(&entity),
        ) else {
            return;
        };
        let reason = error.to_string();
        self.pending.remove(&entity);
        self.refused.insert(
            entity,
            Refusal {
                reason: reason.clone(),
                config: config.clone(),
                body: record.config.clone(),
            },
        );
        events.push(Event {
            name: "refused",
            target: entity,
            payload: json!({"dimension": 3, "reason": reason}),
        });
    }
    /// Removes `entity` from the world and every table; reports the expiry.
    fn retire(
        &mut self,
        world: &mut World,
        entity: Entity,
        reason: &'static str,
        events: &mut Vec<Event>,
    ) {
        let Some(debris) = self.debris.remove(&entity) else {
            return;
        };
        self.meshes.remove(&entity);
        if world.get_entity(debris.owner).is_ok() {
            events.push(Event {
                name: "debris_expired",
                target: debris.owner,
                payload: json!({
                    "fragment": debris.id,
                    "index": debris.index,
                    "reason": reason,
                    "age": debris.age,
                    "volume": debris.volume,
                    "pool": debris.pool,
                }),
            });
        }
        if let Some(mut lookup) = world.get_resource_mut::<EntityLookup>() {
            lookup.0.remove(&debris.id);
        }
        world.despawn(entity);
    }
    /// Recycles the excess of `pool` per the newest fracture's cap and policy.
    pub(super) fn enforce_pool(&mut self, world: &mut World, pool: &str, events: &mut Vec<Event>) {
        let mut members: Vec<(Entity, u64, f32)> = self
            .debris
            .iter()
            .filter(|(_, d)| d.pool == pool)
            .map(|(e, d)| (*e, d.sequence, d.volume))
            .collect();
        let Some(newest) = self
            .debris
            .values()
            .filter(|d| d.pool == pool)
            .max_by_key(|d| d.sequence)
        else {
            return;
        };
        let (cap, policy) = (newest.max_active as usize, newest.recycle);
        if members.len() <= cap {
            return;
        }
        match policy {
            RecyclePolicy::Oldest => members.sort_by_key(|m| m.1),
            RecyclePolicy::Smallest => {
                members.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.1.cmp(&b.1)));
            }
        }
        let excess = members.len() - cap;
        for (entity, _, _) in members.into_iter().take(excess) {
            self.retire(world, entity, "recycled", events);
        }
    }
    /// Advances debris ages, expires, sleeps and recycles. Returns nothing; events are queued.
    pub(super) fn tick_debris(
        &mut self,
        worlds: &mut Worlds,
        world: &mut World,
        events: &mut Vec<Event>,
    ) {
        let dt = std::mem::take(&mut self.tick_time);
        let dead: Vec<Entity> = self
            .debris
            .keys()
            .filter(|e| world.get_entity(**e).is_err())
            .copied()
            .collect();
        for entity in dead {
            self.debris.remove(&entity);
            self.meshes.remove(&entity);
        }
        let mut expired = Vec::new();
        for (entity, debris) in &mut self.debris {
            debris.age += dt;
            if debris.lifetime > 0. && debris.age >= debris.lifetime {
                expired.push(*entity);
                continue;
            }
            let id = entity.to_bits();
            if debris.sleep_velocity > 0.
                && let Some(velocity) = worlds.three.velocity(id)
            {
                let slow = Vec3::from(velocity.linear).length() <= debris.sleep_velocity
                    && Vec3::from(velocity.angular).length() <= debris.sleep_velocity;
                if slow {
                    debris.slow_for += dt;
                    if debris.slow_for >= SLEEP_GRACE && worlds.three.is_sleeping(id) == Ok(false) {
                        // Only dynamic bodies can sleep; anything else is left alone.
                        let _ = worlds.three.sleep(id);
                    }
                } else {
                    debris.slow_for = 0.;
                }
            }
        }
        for entity in expired {
            self.retire(world, entity, "lifetime", events);
        }
        let pools: BTreeSet<String> = self.debris.values().map(|d| d.pool.clone()).collect();
        for pool in pools {
            self.enforce_pool(world, &pool, events);
        }
    }
    /// Pending contact load that crossed a threshold or exhausted health.
    pub(super) fn collect_triggers(&mut self, world: &World) -> Vec<(Entity, Trigger)> {
        let pending = std::mem::take(&mut self.pending);
        let mut triggers = Vec::new();
        for (entity, load) in pending {
            let Some(config) = world.get::<Destructible3D>(entity) else {
                continue;
            };
            if world.get::<Fractured>(entity).is_some() {
                continue;
            }
            let damage = self.damage.entry(entity).or_default();
            *damage += load.damage;
            let measure = match config.threshold_mode {
                ThresholdMode::Impulse => load.peak_impulse,
                ThresholdMode::Force => load.peak_force,
            };
            let cause = if measure >= config.threshold {
                "threshold"
            } else if config.health.is_some_and(|h| *damage >= h) {
                "damage"
            } else {
                continue;
            };
            triggers.push((
                entity,
                Trigger {
                    point: load.point,
                    impulse: load.peak_impulse,
                    force: load.peak_force,
                    cause,
                },
            ));
        }
        triggers
    }
}
