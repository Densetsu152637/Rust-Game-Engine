//! Owned tags, loose tags and ongoing-requirement inhibition.
use super::{AbilitySystem, ActorId, MAX_LOOSE_TAGS};
use crate::ability::defs::InhibitionPolicy;
use crate::ability::tags::{TagContainer, valid_tag};
use crate::error::ActorError;

impl AbilitySystem {
    /// The tags the actor owns, or `None` for an unknown actor.
    pub fn tags(&self, actor: ActorId) -> Option<&TagContainer> {
        self.actors.get(&actor).map(|a| &a.tags)
    }

    /// Owned tags (loose, granted by effects, owned by active abilities).
    pub fn has_tag(&self, actor: ActorId, tag: &str, exact: bool) -> bool {
        self.actors
            .get(&actor)
            .is_some_and(|a| a.tags.has(tag, exact))
    }

    /// Adds one count of a loose tag.
    ///
    /// # Errors
    /// Unknown actor, invalid tag or [`MAX_LOOSE_TAGS`] distinct loose tags.
    pub fn add_loose_tag(&mut self, actor: ActorId, tag: &str) -> Result<(), ActorError> {
        if !valid_tag(tag) {
            return Err(ActorError::InvalidTag {
                tag: tag.to_owned(),
            });
        }
        let a = self
            .actors
            .get_mut(&actor)
            .ok_or(ActorError::UnknownActor { actor })?;
        if a.loose.count(tag) == 0 && a.loose.len() >= MAX_LOOSE_TAGS {
            return Err(ActorError::TooManyLooseTags);
        }
        a.loose.add(tag);
        self.refresh(actor);
        Ok(())
    }

    /// Drops one count of a loose tag; false for an unknown actor or an absent tag.
    pub fn remove_loose_tag(&mut self, actor: ActorId, tag: &str) -> bool {
        let removed = self
            .actors
            .get_mut(&actor)
            .is_some_and(|a| a.loose.remove(tag));
        if removed {
            self.refresh(actor);
        }
        removed
    }

    fn rebuild_tags(&mut self, id: ActorId) {
        let library = &self.library;
        let Some(actor) = self.actors.get_mut(&id) else {
            return;
        };
        let mut tags = actor.loose.clone();
        for effect in &actor.effects {
            if !effect.inhibited {
                tags.add_all(&library.effect_at(effect.def).granted_tags);
            }
        }
        let mut blocked = TagContainer::new();
        for instance in self.instances.values().filter(|i| i.actor == id) {
            let def = library.ability_at(instance.def);
            tags.add_all(&def.activation_owned_tags);
            blocked.add_all(&def.block_abilities_with_tags);
        }
        actor.tags = tags;
        actor.blocked = blocked;
    }

    /// Rebuilds tags and re-evaluates ongoing requirements in handle order; resumed
    /// periodic effects follow their inhibition policy.
    pub(super) fn update_inhibition(&mut self, id: ActorId) {
        self.rebuild_tags(id);
        let library = self.library.clone();
        let now = self.now;
        let mut execute = Vec::new();
        let count = self.actors.get(&id).map_or(0, |a| a.effects.len());
        for i in 0..count {
            let Some(actor) = self.actors.get_mut(&id) else {
                return;
            };
            let def = library.effect_at(actor.effects[i].def);
            if def.ongoing.is_empty() {
                continue;
            }
            let met = def.ongoing.met(&actor.tags);
            let effect = &mut actor.effects[i];
            if met != effect.inhibited {
                continue;
            }
            effect.inhibited = !met;
            if met && def.is_periodic() {
                match def.inhibition {
                    InhibitionPolicy::NeverReset => {}
                    InhibitionPolicy::ResetPeriod => {
                        effect.anchor = now;
                        effect.periods = 0;
                    }
                    InhibitionPolicy::ExecuteAndResetPeriod => {
                        effect.anchor = now;
                        effect.periods = 0;
                        if effect.predicted.is_none() {
                            effect.executions += 1;
                            execute.push(effect.handle);
                        }
                    }
                }
            }
            self.rebuild_tags(id);
        }
        for handle in execute {
            if let Some(e) = self.effect(id, handle).cloned() {
                self.execute(id, e.def, &e.spec, &e.captures, e.stacks);
            }
        }
    }

    /// Tags, inhibition and current values after a change on `id`.
    pub(crate) fn refresh(&mut self, id: ActorId) {
        self.update_inhibition(id);
        self.recompute(id, true);
    }
}
