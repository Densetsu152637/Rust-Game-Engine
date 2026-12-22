//! Parsing, validation and name indexing of a [`Definitions`] document.
use super::{
    AbilityDef, AttributeDef, Bound, CommitPolicy, DOCUMENT_VERSION, Definitions, DurationPolicy,
    EffectDef, Library, MAX_ABILITIES, MAX_ABS_VALUE, MAX_ATTRIBUTE_SETS, MAX_ATTRIBUTES_PER_SET,
    MAX_EFFECTS, MAX_MODIFIERS, MAX_NAME_LEN, MAX_SECONDS, MAX_STACKS, MAX_STEPS, MAX_TAGS,
    MIN_PERIOD, Magnitude, StackKind, Step,
};
use crate::ability::tags::valid_tag;
use crate::error::DefinitionError;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Definition name to index.
type Index = BTreeMap<String, usize>;
/// Attribute name to set index and position in the set.
type AttributeIndex = BTreeMap<String, (usize, usize)>;

fn name_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_NAME_LEN && !name.chars().any(char::is_control)
}

fn finite(v: f32, what: &str) -> Result<(), String> {
    if v.is_finite() && v.abs() <= MAX_ABS_VALUE {
        Ok(())
    } else {
        Err(format!("{what} must be finite and within ±{MAX_ABS_VALUE}"))
    }
}

fn tags_ok<'a>(tags: impl IntoIterator<Item = &'a String>, what: &str) -> Result<(), String> {
    let mut n = 0;
    for tag in tags {
        n += 1;
        if !valid_tag(tag) {
            return Err(format!(
                "{what}: invalid tag {tag:?} (dotted segments of letters, digits and _)"
            ));
        }
    }
    if n > MAX_TAGS * 2 {
        return Err(format!("{what}: at most {MAX_TAGS} tags per list"));
    }
    Ok(())
}

fn list_ok(tags: &[String], what: &str) -> Result<(), String> {
    if tags.len() > MAX_TAGS {
        return Err(format!("{what}: at most {MAX_TAGS} tags"));
    }
    tags_ok(tags, what)
}

fn seconds_ok(v: f32, what: &str) -> Result<(), String> {
    if v.is_finite() && (0.0..=MAX_SECONDS).contains(&v) {
        Ok(())
    } else {
        Err(format!("{what} must be 0..={MAX_SECONDS} seconds"))
    }
}

impl Definitions {
    /// Parses and validates a JSON document.
    ///
    /// # Errors
    /// [`DefinitionError::Json`] for bytes that are not a document, otherwise the errors of
    /// [`Self::compile`].
    pub fn from_json(bytes: &[u8]) -> Result<Arc<Library>, DefinitionError> {
        let doc: Definitions = serde_json::from_slice(bytes)?;
        doc.compile()
    }

    /// Validates the document and indexes it by name.
    ///
    /// # Errors
    /// The first problem: the version, a count limit, then items, quests, attribute sets,
    /// effects and abilities.
    pub fn compile(self) -> Result<Arc<Library>, DefinitionError> {
        if self.version != DOCUMENT_VERSION {
            return Err(DefinitionError::Version);
        }
        if self.attribute_sets.len() > MAX_ATTRIBUTE_SETS
            || self.effects.len() > MAX_EFFECTS
            || self.abilities.len() > MAX_ABILITIES
        {
            return Err(DefinitionError::TooMany);
        }
        self.check_items_and_quests()?;
        let (sets, attributes) = self.index_attributes()?;
        let effects = self.index_effects(&attributes)?;
        let abilities = self.index_abilities(&effects)?;
        Ok(Arc::new(Library {
            doc: self,
            sets,
            attributes,
            effects,
            abilities,
        }))
    }

    fn check_items_and_quests(&self) -> Result<(), DefinitionError> {
        crate::inventory::validate_items(&self.items)?;
        let effect_names: BTreeSet<&str> = self.effects.iter().map(|e| e.name.as_str()).collect();
        let item_ids: BTreeSet<&str> = self.items.iter().map(|i| i.id.as_str()).collect();
        for item in &self.items {
            if let Some(effect) = &item.equip_effect
                && !effect_names.contains(effect.as_str())
            {
                return Err(DefinitionError::UnknownEquipEffect {
                    item: item.id.clone(),
                    effect: effect.clone(),
                });
            }
        }
        crate::quest::validate_quests(&self.quests, &item_ids, &effect_names)?;
        Ok(())
    }

    fn index_attributes(&self) -> Result<(Index, AttributeIndex), DefinitionError> {
        let mut sets = BTreeMap::new();
        let mut attributes = BTreeMap::new();
        for (si, set) in self.attribute_sets.iter().enumerate() {
            let invalid = |reason| DefinitionError::AttributeSet {
                name: set.name.clone(),
                reason,
            };
            if !name_ok(&set.name) || sets.insert(set.name.clone(), si).is_some() {
                return Err(invalid(format!(
                    "attribute set name {:?} is empty, too long or repeated",
                    set.name
                )));
            }
            if set.attributes.len() > MAX_ATTRIBUTES_PER_SET {
                return Err(invalid(format!(
                    "attribute set {}: at most {MAX_ATTRIBUTES_PER_SET} attributes",
                    set.name
                )));
            }
            let mut earlier: Vec<&str> = Vec::new();
            for (ai, attribute) in set.attributes.iter().enumerate() {
                let invalid = |reason| DefinitionError::Attribute {
                    name: attribute.name.clone(),
                    reason,
                };
                if !name_ok(&attribute.name)
                    || attributes
                        .insert(attribute.name.clone(), (si, ai))
                        .is_some()
                {
                    return Err(invalid(format!(
                        "attribute name {:?} is empty, too long or repeated across sets",
                        attribute.name
                    )));
                }
                check_attribute(attribute, &earlier, &set.name).map_err(invalid)?;
                earlier.push(&attribute.name);
            }
        }
        Ok((sets, attributes))
    }

    fn index_effects(&self, attributes: &AttributeIndex) -> Result<Index, DefinitionError> {
        let mut effects = BTreeMap::new();
        for (i, effect) in self.effects.iter().enumerate() {
            let invalid = |reason| DefinitionError::Effect {
                name: effect.name.clone(),
                reason,
            };
            if !name_ok(&effect.name) || effects.insert(effect.name.clone(), i).is_some() {
                return Err(invalid(format!(
                    "effect name {:?} is empty, too long or repeated",
                    effect.name
                )));
            }
            check_effect(effect, attributes).map_err(invalid)?;
        }
        Ok(effects)
    }

    fn index_abilities(&self, effects: &Index) -> Result<Index, DefinitionError> {
        let mut abilities = BTreeMap::new();
        for (i, ability) in self.abilities.iter().enumerate() {
            let invalid = |reason| DefinitionError::Ability {
                name: ability.name.clone(),
                reason,
            };
            if !name_ok(&ability.name) || abilities.insert(ability.name.clone(), i).is_some() {
                return Err(invalid(format!(
                    "ability name {:?} is empty, too long or repeated",
                    ability.name
                )));
            }
            check_ability(ability, &self.effects, effects).map_err(invalid)?;
        }
        Ok(abilities)
    }
}

/// `attribute`'s base and clamp bounds; a bound may only name one of the `earlier`
/// attributes of the set.
fn check_attribute(attribute: &AttributeDef, earlier: &[&str], set: &str) -> Result<(), String> {
    let what = format!("attribute {}", attribute.name);
    finite(attribute.base, &what)?;
    for bound in [&attribute.min, &attribute.max].into_iter().flatten() {
        match bound {
            Bound::Value(v) => finite(*v, &what)?,
            Bound::Attribute(other) if !earlier.contains(&other.as_str()) => {
                return Err(format!(
                    "{what}: bound {other:?} must be an earlier attribute of set {set}"
                ));
            }
            Bound::Attribute(_) => {}
        }
    }
    if let (Some(Bound::Value(lo)), Some(Bound::Value(hi))) = (&attribute.min, &attribute.max)
        && lo > hi
    {
        return Err(format!("{what}: min is above max"));
    }
    Ok(())
}

fn check_effect(
    effect: &EffectDef,
    attributes: &BTreeMap<String, (usize, usize)>,
) -> Result<(), String> {
    let what = format!("effect {}", effect.name);
    seconds_ok(effect.duration, &format!("{what}: duration"))?;
    seconds_ok(effect.period, &format!("{what}: period"))?;
    match effect.policy {
        DurationPolicy::Instant => {
            if effect.period != 0.0
                || !effect.granted_tags.is_empty()
                || effect.stacking.kind != StackKind::None
                || !effect.ongoing.is_empty()
            {
                return Err(format!(
                    "{what}: instant effects cannot be periodic, stack, grant tags or have ongoing requirements"
                ));
            }
        }
        DurationPolicy::Duration if effect.duration <= 0.0 => {
            return Err(format!("{what}: the duration policy needs duration > 0"));
        }
        _ => {}
    }
    if effect.period != 0.0 && effect.period < MIN_PERIOD {
        return Err(format!("{what}: period must be 0 or at least {MIN_PERIOD}"));
    }
    if effect.modifiers.len() > MAX_MODIFIERS {
        return Err(format!("{what}: at most {MAX_MODIFIERS} modifiers"));
    }
    for modifier in &effect.modifiers {
        if !attributes.contains_key(&modifier.attribute) {
            return Err(format!(
                "{what}: unknown attribute {:?}",
                modifier.attribute
            ));
        }
        match &modifier.magnitude {
            Magnitude::Scalable(s) => {
                finite(s.value, &what)?;
                finite(s.per_level, &what)?;
            }
            Magnitude::AttributeBased(a) => {
                if !attributes.contains_key(&a.attribute) {
                    return Err(format!(
                        "{what}: magnitude reads unknown attribute {:?}",
                        a.attribute
                    ));
                }
                for v in [a.coefficient, a.pre_add, a.post_add] {
                    finite(v, &what)?;
                }
            }
        }
    }
    let stacking = &effect.stacking;
    if !(1..=MAX_STACKS).contains(&stacking.limit) {
        return Err(format!("{what}: stack limit must be 1..={MAX_STACKS}"));
    }
    list_ok(&effect.granted_tags, &what)?;
    list_ok(&effect.asset_tags, &what)?;
    list_ok(&effect.remove_effects_with_tags, &what)?;
    tags_ok(effect.application.tags(), &what)?;
    tags_ok(effect.ongoing.tags(), &what)?;
    Ok(())
}

fn check_ability(
    ability: &AbilityDef,
    effect_defs: &[EffectDef],
    effects: &BTreeMap<String, usize>,
) -> Result<(), String> {
    let what = format!("ability {}", ability.name);
    let effect = |name: &str| {
        effects
            .get(name)
            .map(|&i| &effect_defs[i])
            .ok_or_else(|| format!("{what}: unknown effect {name:?}"))
    };
    if let Some(cost) = &ability.cost
        && effect(cost)?.policy != DurationPolicy::Instant
    {
        return Err(format!("{what}: cost effect {cost} must be instant"));
    }
    if let Some(cooldown) = &ability.cooldown {
        let def = effect(cooldown)?;
        if def.policy != DurationPolicy::Duration || def.granted_tags.is_empty() {
            return Err(format!(
                "{what}: cooldown effect {cooldown} must use the duration policy and grant a tag"
            ));
        }
    }
    for list in [
        &ability.tags,
        &ability.activation_owned_tags,
        &ability.cancel_abilities_with_tags,
        &ability.block_abilities_with_tags,
    ] {
        list_ok(list, &what)?;
    }
    for rule in [&ability.owner, &ability.source, &ability.target] {
        tags_ok(rule.tags(), &what)?;
    }
    if ability.native.is_some() && !ability.steps.is_empty() {
        return Err(format!("{what}: native and steps are exclusive"));
    }
    if let Some(native) = &ability.native
        && (native.is_empty() || native.len() > 128)
    {
        return Err(format!(
            "{what}: native behaviour names are 1-128 characters"
        ));
    }
    if ability.steps.len() > MAX_STEPS {
        return Err(format!("{what}: at most {MAX_STEPS} steps"));
    }
    let mut commits = 0;
    for step in &ability.steps {
        match step {
            Step::Commit => commits += 1,
            Step::ApplyEffect(a) => {
                effect(&a.effect)?;
                if a.level == Some(0) {
                    return Err(format!("{what}: effect levels start at 1"));
                }
            }
            Step::Wait(w) => seconds_ok(w.seconds, &format!("{what}: wait"))?,
            Step::EmitEvent(e) => {
                if e.event.is_empty()
                    || e.event.len() > 128
                    || e.event.chars().any(char::is_control)
                {
                    return Err(format!("{what}: event names are 1-128 characters"));
                }
            }
        }
    }
    if ability.commit == CommitPolicy::Manual && ability.native.is_none() && commits == 0 {
        return Err(format!(
            "{what}: a manual commit policy needs a commit step"
        ));
    }
    if ability.triggers.len() > MAX_TAGS
        || ability
            .triggers
            .iter()
            .any(|t| t.is_empty() || t.len() > 128 || t.chars().any(char::is_control))
    {
        return Err(format!(
            "{what}: at most {MAX_TAGS} triggers of 1-128 characters"
        ));
    }
    Ok(())
}
