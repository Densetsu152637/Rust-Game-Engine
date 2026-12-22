//! Prediction-ledger hooks: committing or undoing a key's journaled side effects.
use super::{AbilitySystem, CancelReason, JournalOp, Outcome, RemoveReason};
use engine_net_predict::{PredictionHooks, PredictionKey, UndoReason};
use std::collections::BTreeSet;

impl PredictionHooks for AbilitySystem {
    /// Keeps the key's side effects: predicted instant stand-ins execute on base values,
    /// other effects and ability instances become authoritative.
    fn commit(&mut self, key: PredictionKey) {
        let Some(ops) = self.journals.remove(&key) else {
            return;
        };
        let mut touched = BTreeSet::new();
        for op in ops {
            match op {
                JournalOp::Added { actor, handle } => {
                    let Some(effect) = self.effect_mut(actor, handle) else {
                        continue;
                    };
                    if effect.predicted != Some(key) {
                        continue;
                    }
                    touched.insert(actor);
                    if effect.stand_in {
                        // `effect_mut` found both just above.
                        let Some(a) = self.actors.get_mut(&actor) else {
                            continue;
                        };
                        let Ok(i) = a.effects.binary_search_by_key(&handle, |e| e.handle) else {
                            continue;
                        };
                        let e = a.effects.remove(i);
                        self.execute(actor, e.def, &e.spec, &e.captures, 1);
                    } else {
                        effect.predicted = None;
                    }
                }
                JournalOp::Activated { instance } => {
                    if let Some(i) = self.instances.get_mut(&instance)
                        && i.key == Some(key)
                    {
                        i.key = None;
                    }
                }
                JournalOp::Replaced { .. } | JournalOp::Removed { .. } => {}
            }
        }
        for actor in touched {
            self.refresh(actor);
        }
    }

    /// Reverts the key's side effects newest first: added effects are removed, stacked or
    /// removed effects restored, predicted activations cancelled.
    fn undo(&mut self, key: PredictionKey, _reason: UndoReason) {
        let Some(ops) = self.journals.remove(&key) else {
            return;
        };
        let mut touched = BTreeSet::new();
        for op in ops.into_iter().rev() {
            match op {
                JournalOp::Added { actor, handle } => {
                    self.remove_internal(actor, handle, RemoveReason::PredictionUndone);
                    touched.insert(actor);
                }
                JournalOp::Replaced { actor, before }
                | JournalOp::Removed {
                    actor,
                    effect: before,
                } => {
                    self.insert_effect(actor, *before);
                    touched.insert(actor);
                }
                JournalOp::Activated { instance } => {
                    if let Some(i) = self.instances.get(&instance) {
                        touched.insert(i.actor);
                        self.finish(instance, Outcome::Cancelled(CancelReason::PredictionUndone));
                    }
                }
            }
        }
        for actor in touched {
            self.refresh(actor);
        }
    }
}
