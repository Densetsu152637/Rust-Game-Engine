//! Applying, executing, removing and ticking active gameplay effects.
use super::{
    AbilitySystem, ActiveEffect, ActorId, ApplyFailure, EffectHandle, EffectInfo, EffectSpec,
    GameplayEvent, JournalOp, MAX_EFFECTS_PER_ACTOR, MAX_EXECUTIONS_PER_TICK, RemoveReason,
    TIME_EPSILON, clamp, execute_op,
};
use crate::ability::defs::{
    Capture, CaptureFrom, DurationPolicy, DurationRefresh, EffectDef, Magnitude, PeriodReset,
    StackExpiration, StackKind,
};
use crate::ability::tags::tag_matches;
use engine_net_predict::PredictionKey;

impl AbilitySystem {
    pub(crate) fn effect(&self, actor: ActorId, handle: EffectHandle) -> Option<&ActiveEffect> {
        let a = self.actors.get(&actor)?;
        a.effects
            .binary_search_by_key(&handle, |e| e.handle)
            .ok()
            .map(|i| &a.effects[i])
    }

    pub(super) fn effect_mut(
        &mut self,
        actor: ActorId,
        handle: EffectHandle,
    ) -> Option<&mut ActiveEffect> {
        let a = self.actors.get_mut(&actor)?;
        let i = a.effects.binary_search_by_key(&handle, |e| e.handle).ok()?;
        Some(&mut a.effects[i])
    }

    pub(super) fn insert_effect(&mut self, actor: ActorId, effect: ActiveEffect) {
        if let Some(a) = self.actors.get_mut(&actor) {
            match a.effects.binary_search_by_key(&effect.handle, |e| e.handle) {
                Ok(i) => a.effects[i] = effect,
                Err(i) => a.effects.insert(i, effect),
            }
        }
    }

    fn journal(&mut self, key: Option<PredictionKey>, op: JournalOp) {
        if let Some(key) = key {
            self.journals.entry(key).or_default().push(op);
        }
    }

    /// Active effects on `actor`, in handle order.
    pub fn effects(&self, actor: ActorId) -> Vec<EffectInfo> {
        let Some(a) = self.actors.get(&actor) else {
            return Vec::new();
        };
        a.effects
            .iter()
            .map(|e| EffectInfo {
                handle: e.handle,
                effect: e.spec.effect.clone(),
                source: e.spec.source,
                level: e.spec.level,
                stacks: e.stacks,
                remaining: e.duration.map(|d| (e.start + d - self.now).max(0.0) as f32),
                executions: e.executions,
                inhibited: e.inhibited,
                predicted: e.predicted.is_some(),
            })
            .collect()
    }

    /// Builds a spec of `effect` from `source` at `level`, capturing the source's snapshot
    /// attributes now.
    ///
    /// # Errors
    /// Unknown effect name.
    pub fn make_spec(
        &self,
        effect: &str,
        source: ActorId,
        level: u32,
    ) -> Result<EffectSpec, ApplyFailure> {
        let (def, _) = self
            .library
            .effect(effect)
            .ok_or(ApplyFailure::UnknownEffect)?;
        Ok(self.spec_at(def, source, level, None))
    }

    pub(crate) fn spec_at(
        &self,
        def: usize,
        source: ActorId,
        level: u32,
        key: Option<PredictionKey>,
    ) -> EffectSpec {
        let effect = self.library.effect_at(def);
        let mut spec = EffectSpec {
            effect: effect.name.clone(),
            level: level.max(1),
            source,
            key,
            def,
            source_captures: Vec::new(),
        };
        spec.source_captures = effect
            .modifiers
            .iter()
            .map(|m| match &m.magnitude {
                Magnitude::AttributeBased(a)
                    if a.from == CaptureFrom::Source && a.capture == Capture::Snapshot =>
                {
                    Some(self.magnitude(m, None, &spec, source, None))
                }
                _ => None,
            })
            .collect();
        spec
    }

    /// Shorthand for [`Self::make_spec`] + [`Self::apply_spec`].
    ///
    /// # Errors
    /// See [`ApplyFailure`]; a failure changes nothing.
    pub fn apply_effect(
        &mut self,
        source: ActorId,
        target: ActorId,
        effect: &str,
        level: u32,
        key: Option<PredictionKey>,
    ) -> Result<Option<EffectHandle>, ApplyFailure> {
        let mut spec = self.make_spec(effect, source, level)?;
        spec.key = key;
        self.apply_spec(spec, target)
    }

    /// Applies a spec to `target`. Instant effects execute on base values and return
    /// `None` (a predicted instant effect returns the handle of its stand-in); duration and
    /// infinite effects return the handle of the new or stacked active effect.
    ///
    /// # Errors
    /// See [`ApplyFailure`]; a failure changes nothing.
    pub fn apply_spec(
        &mut self,
        spec: EffectSpec,
        target: ActorId,
    ) -> Result<Option<EffectHandle>, ApplyFailure> {
        let library = self.library.clone();
        let def = library
            .definitions()
            .effects
            .get(spec.def)
            .ok_or(ApplyFailure::UnknownEffect)?;
        let actor = self.actors.get(&target).ok_or(ApplyFailure::UnknownActor)?;
        if !def.application.met(&actor.tags) {
            return Err(ApplyFailure::ApplicationTags);
        }
        let key = spec.key;
        let existing = (def.policy != DurationPolicy::Instant
            && def.stacking.kind != StackKind::None)
            .then(|| {
                actor.effects.iter().find(|e| {
                    !e.stand_in
                        && e.def == spec.def
                        && (def.stacking.kind == StackKind::ByTarget
                            || e.spec.source == spec.source)
                })
            })
            .flatten()
            .map(|e| (e.handle, e.stacks));
        let adds_effect =
            existing.is_none() && (def.policy != DurationPolicy::Instant || key.is_some());
        if adds_effect && actor.effects.len() >= MAX_EFFECTS_PER_ACTOR {
            return Err(ApplyFailure::Capacity);
        }
        if let Some((_, stacks)) = existing
            && stacks >= def.stacking.limit
            && def.stacking.deny_overflow
        {
            return Err(ApplyFailure::StackOverflow);
        }
        if !def.remove_effects_with_tags.is_empty() {
            self.remove_matching(target, &def.remove_effects_with_tags, key, Some(spec.def));
        }
        if let Some((handle, _)) = existing {
            return self.stack_onto(target, handle, def, &spec);
        }
        if def.policy == DurationPolicy::Instant && key.is_none() {
            self.push(GameplayEvent::EffectApplied {
                target,
                source: spec.source,
                effect: def.name.clone(),
                handle: None,
                stacks: 1,
                predicted: false,
            });
            let captures = self.captures(def, &spec, target, false);
            self.execute(target, spec.def, &spec, &captures, 1);
            return Ok(None);
        }
        Ok(Some(self.add_active(spec, def, target)))
    }

    /// Adds one stack to the existing effect `handle` (up to the limit), refreshing its
    /// duration and period as the stacking policy says.
    fn stack_onto(
        &mut self,
        target: ActorId,
        handle: EffectHandle,
        def: &EffectDef,
        spec: &EffectSpec,
    ) -> Result<Option<EffectHandle>, ApplyFailure> {
        let key = spec.key;
        let now = self.now;
        let Some(effect) = self.effect_mut(target, handle) else {
            return Err(ApplyFailure::UnknownActor);
        };
        let before = effect.clone();
        if effect.stacks < def.stacking.limit {
            effect.stacks += 1;
        }
        if def.stacking.duration_refresh == DurationRefresh::RefreshOnSuccess {
            effect.start = now;
        }
        if def.stacking.period_reset == PeriodReset::ResetOnSuccess {
            effect.anchor = now;
            effect.periods = 0;
        }
        let stacks = effect.stacks;
        self.journal(
            key,
            JournalOp::Replaced {
                actor: target,
                before: Box::new(before),
            },
        );
        self.push(GameplayEvent::EffectApplied {
            target,
            source: spec.source,
            effect: def.name.clone(),
            handle: Some(handle),
            stacks,
            predicted: key.is_some(),
        });
        self.refresh(target);
        Ok(Some(handle))
    }

    /// Inserts a new active effect (or the stand-in of a predicted instant effect),
    /// journals and announces it, and runs an `execute_on_application` period.
    fn add_active(&mut self, spec: EffectSpec, def: &EffectDef, target: ActorId) -> EffectHandle {
        let key = spec.key;
        let now = self.now;
        let stand_in = def.policy == DurationPolicy::Instant;
        let captures = self.captures(def, &spec, target, stand_in);
        let handle = EffectHandle(self.next_handle);
        self.next_handle += 1;
        let inhibited = !def.ongoing.met(&self.actors[&target].tags);
        let source = spec.source;
        let effect = ActiveEffect {
            handle,
            def: spec.def,
            spec,
            captures,
            start: now,
            duration: (def.policy == DurationPolicy::Duration).then_some(f64::from(def.duration)),
            anchor: now,
            periods: 0,
            executions: 0,
            stacks: 1,
            inhibited,
            predicted: key,
            stand_in,
        };
        self.insert_effect(target, effect);
        self.journal(
            key,
            JournalOp::Added {
                actor: target,
                handle,
            },
        );
        self.push(GameplayEvent::EffectApplied {
            target,
            source,
            effect: def.name.clone(),
            handle: Some(handle),
            stacks: 1,
            predicted: key.is_some(),
        });
        self.update_inhibition(target);
        if def.is_periodic()
            && def.execute_on_application
            && key.is_none()
            && let Some(e) = self.effect_mut(target, handle)
            && !e.inhibited
        {
            e.executions += 1;
            let e = e.clone();
            self.execute(target, e.def, &e.spec, &e.captures, e.stacks);
        }
        self.recompute(target, true);
        handle
    }

    /// Final magnitudes fixed at application: the spec's source snapshots, target snapshots,
    /// and with `all` every other modifier too.
    fn captures(
        &self,
        def: &EffectDef,
        spec: &EffectSpec,
        target: ActorId,
        all: bool,
    ) -> Vec<Option<f32>> {
        def.modifiers
            .iter()
            .enumerate()
            .map(|(i, m)| {
                if let Some(v) = spec.source_captures.get(i).copied().flatten() {
                    return Some(v);
                }
                let snapshot_target = matches!(&m.magnitude, Magnitude::AttributeBased(a)
                    if a.from == CaptureFrom::Target && a.capture == Capture::Snapshot);
                (all || snapshot_target).then(|| self.magnitude(m, None, spec, target, None))
            })
            .collect()
    }

    /// Runs an effect's modifiers on base values once.
    pub(super) fn execute(
        &mut self,
        target: ActorId,
        def: usize,
        spec: &EffectSpec,
        captures: &[Option<f32>],
        stacks: u32,
    ) {
        let library = self.library.clone();
        for (mi, modifier) in library.effect_at(def).modifiers.iter().enumerate() {
            let m = self.magnitude(
                modifier,
                captures.get(mi).copied().flatten(),
                spec,
                target,
                None,
            );
            let Some(actor) = self.actors.get(&target) else {
                return;
            };
            let Some(&i) = actor.lookup.get(&modifier.attribute) else {
                continue;
            };
            let base = actor.slots[i].value.base;
            let (lo, hi) = self.bounds(actor, i, None);
            let v = clamp(execute_op(modifier.op, base, m, stacks as f32), lo, hi);
            if let Some(actor) = self.actors.get_mut(&target) {
                actor.slots[i].value.base = if v.is_finite() { v } else { base };
            }
        }
        self.recompute(target, true);
    }

    pub(super) fn remove_internal(
        &mut self,
        actor: ActorId,
        handle: EffectHandle,
        reason: RemoveReason,
    ) -> Option<ActiveEffect> {
        let a = self.actors.get_mut(&actor)?;
        let i = a.effects.binary_search_by_key(&handle, |e| e.handle).ok()?;
        let effect = a.effects.remove(i);
        self.push(GameplayEvent::EffectRemoved {
            target: actor,
            effect: effect.spec.effect.clone(),
            handle,
            reason,
        });
        Some(effect)
    }

    fn remove_matching(
        &mut self,
        target: ActorId,
        tags: &[String],
        key: Option<PredictionKey>,
        except_def: Option<usize>,
    ) -> usize {
        let library = self.library.clone();
        let Some(actor) = self.actors.get(&target) else {
            return 0;
        };
        let doomed: Vec<EffectHandle> = actor
            .effects
            .iter()
            .filter(|e| Some(e.def) != except_def)
            .filter(|e| {
                let def = library.effect_at(e.def);
                def.asset_tags
                    .iter()
                    .chain(&def.granted_tags)
                    .any(|t| tags.iter().any(|q| tag_matches(t, q)))
            })
            .map(|e| e.handle)
            .collect();
        for &handle in &doomed {
            if let Some(effect) = self.remove_internal(target, handle, RemoveReason::RemovedByTags)
            {
                self.journal(
                    key,
                    JournalOp::Removed {
                        actor: target,
                        effect: Box::new(effect),
                    },
                );
            }
        }
        if !doomed.is_empty() {
            self.refresh(target);
        }
        doomed.len()
    }

    /// Removes one active effect.
    pub fn remove_effect(&mut self, target: ActorId, handle: EffectHandle) -> bool {
        let removed = self
            .remove_internal(target, handle, RemoveReason::Removed)
            .is_some();
        if removed {
            self.refresh(target);
        }
        removed
    }

    /// Removes active effects whose asset or granted tags match any of `tags`
    /// (hierarchically).
    pub fn remove_effects_with_tags(&mut self, target: ActorId, tags: &[String]) -> usize {
        self.remove_matching(target, tags, None, None)
    }

    /// Advances time: periodic executions (in actor then handle order), expiry and stack
    /// expiration, then re-aggregates every actor so live captures across actors settle.
    pub fn tick_effects(&mut self, dt: f32) {
        if !(dt.is_finite() && dt > 0.0) {
            return;
        }
        self.now += f64::from(dt);
        let now = self.now;
        let library = self.library.clone();
        let ids = self.actor_ids();
        for id in &ids {
            let id = *id;
            self.update_inhibition(id);
            let handles: Vec<EffectHandle> =
                self.actors[&id].effects.iter().map(|e| e.handle).collect();
            let mut removed = false;
            for handle in handles {
                let Some(effect) = self.effect_mut(id, handle) else {
                    continue;
                };
                let def = library.effect_at(effect.def);
                if def.is_periodic() {
                    let end = effect.duration.map_or(now, |d| now.min(effect.start + d));
                    let period = f64::from(def.period);
                    let mut due = 0;
                    while effect.anchor + (effect.periods + 1) as f64 * period <= end + TIME_EPSILON
                    {
                        if due == MAX_EXECUTIONS_PER_TICK {
                            effect.periods =
                                ((end + TIME_EPSILON - effect.anchor) / period).floor() as u64;
                            break;
                        }
                        effect.periods += 1;
                        due += 1;
                    }
                    if due > 0 && !effect.inhibited && effect.predicted.is_none() {
                        effect.executions += due;
                        let e = effect.clone();
                        for _ in 0..due {
                            self.execute(id, e.def, &e.spec, &e.captures, e.stacks);
                        }
                    }
                }
                let Some(effect) = self.effect_mut(id, handle) else {
                    continue;
                };
                let Some(duration) = effect.duration else {
                    continue;
                };
                if now + TIME_EPSILON < effect.start + duration {
                    continue;
                }
                match def.stacking.expiration {
                    StackExpiration::RemoveSingleStack if effect.stacks > 1 => {
                        effect.stacks -= 1;
                        effect.start = now;
                    }
                    StackExpiration::RefreshDuration => effect.start = now,
                    _ => {
                        self.remove_internal(id, handle, RemoveReason::Expired);
                        removed = true;
                    }
                }
            }
            if removed {
                self.update_inhibition(id);
            }
        }
        for id in ids {
            self.recompute(id, true);
        }
    }
}
