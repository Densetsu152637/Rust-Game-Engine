//! Attribute reads, modifier magnitudes and current-value aggregation.
use super::{AbilitySystem, Actor, ActorId, EffectSpec, GameplayEvent, clamp};
use crate::ability::defs::{
    Bound, CaptureFrom, DurationPolicy, EffectDef, Magnitude, ModOp, ModifierDef,
};

impl AbilitySystem {
    /// Clamp bounds of slot `i`, reading bound attributes from `current` when given (the
    /// values being recomputed) or the stored current values.
    pub(super) fn bounds(
        &self,
        actor: &Actor,
        i: usize,
        current: Option<&[f32]>,
    ) -> (Option<f32>, Option<f32>) {
        let slot = &actor.slots[i];
        let def = &self.library.set_at(slot.set).attributes[slot.index];
        let read = |b: &Option<Bound>| match b {
            None => None,
            Some(Bound::Value(v)) => Some(*v),
            Some(Bound::Attribute(name)) => actor.lookup.get(name).map(|&j| match current {
                Some(c) => c[j],
                None => actor.slots[j].value.current,
            }),
        };
        (read(&def.min), read(&def.max))
    }

    /// Reads an attribute's current value; `local` overrides one actor's values with the
    /// in-progress aggregation.
    fn read(&self, actor: ActorId, name: &str, local: Option<(ActorId, &[f32])>) -> Option<f32> {
        let a = self.actors.get(&actor)?;
        let &i = a.lookup.get(name)?;
        Some(match local {
            Some((who, values)) if who == actor => values[i],
            _ => a.slots[i].value.current,
        })
    }

    pub(crate) fn magnitude(
        &self,
        modifier: &ModifierDef,
        captured: Option<f32>,
        spec: &EffectSpec,
        target: ActorId,
        local: Option<(ActorId, &[f32])>,
    ) -> f32 {
        if let Some(v) = captured {
            return v;
        }
        match &modifier.magnitude {
            Magnitude::Scalable(s) => s.at(spec.level),
            Magnitude::AttributeBased(a) => {
                let who = match a.from {
                    CaptureFrom::Source => spec.source,
                    CaptureFrom::Target => target,
                };
                // A missing actor or attribute reads as 0.
                a.from_value(self.read(who, &a.attribute, local).unwrap_or(0.0))
            }
        }
    }

    /// Re-aggregates every current value of `id` in evaluation order:
    /// `override` (latest applied wins) or `((base + Σadd) * (1 + Σ(mul-1))) / (1 + Σ(div-1))`,
    /// then the clamp bounds.
    pub(crate) fn recompute(&mut self, id: ActorId, notify: bool) {
        let Some(actor) = self.actors.get(&id) else {
            return;
        };
        let library = self.library.clone();
        let mut current: Vec<f32> = actor.slots.iter().map(|s| s.value.current).collect();
        for i in 0..actor.slots.len() {
            let slot = &actor.slots[i];
            let (mut add, mut mul, mut div) = (0.0f32, 0.0f32, 0.0f32);
            let mut overridden = None;
            for effect in &actor.effects {
                let def = library.effect_at(effect.def);
                if effect.inhibited || !(effect.stand_in || aggregates(def)) {
                    continue;
                }
                let stacks = effect.stacks as f32;
                for (mi, modifier) in def.modifiers.iter().enumerate() {
                    if modifier.attribute != slot.name {
                        continue;
                    }
                    let m = self.magnitude(
                        modifier,
                        effect.captures[mi],
                        &effect.spec,
                        id,
                        Some((id, &current)),
                    );
                    match modifier.op {
                        ModOp::Add => add += m * stacks,
                        ModOp::Multiply => mul += (m - 1.0) * stacks,
                        ModOp::Divide => div += (m - 1.0) * stacks,
                        ModOp::Override => overridden = Some(m),
                    }
                }
            }
            let base = slot.value.base;
            let v = overridden.unwrap_or_else(|| {
                let v = (base + add) * (1.0 + mul);
                let d = 1.0 + div;
                if d == 0.0 { v } else { v / d }
            });
            let (lo, hi) = self.bounds(actor, i, Some(&current));
            let v = clamp(v, lo, hi);
            current[i] = if v.is_finite() { v } else { base };
        }
        let mut changes = Vec::new();
        if let Some(actor) = self.actors.get_mut(&id) {
            for (slot, value) in actor.slots.iter_mut().zip(current) {
                if slot.value.current.to_bits() != value.to_bits() {
                    changes.push(GameplayEvent::AttributeChanged {
                        actor: id,
                        attribute: slot.name.clone(),
                        old: slot.value.current,
                        new: value,
                        base: slot.value.base,
                    });
                    slot.value.current = value;
                }
            }
        }
        if notify {
            for event in changes {
                self.push(event);
            }
        }
    }
}

/// Non-periodic duration and infinite effects modify current values.
fn aggregates(def: &EffectDef) -> bool {
    def.policy != DurationPolicy::Instant && def.period <= 0.0
}
