//! The `gameplay` asset and the authored `engine.AbilitySystem` component.
use super::progression::component as progression;
use crate::{ComponentDescriptor, Error, Project, Result, Scene};
use bevy_ecs::prelude::Component;
use engine_gameplay::ability::{AbilitySystem, ActorInit, Definitions, Library};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};

/// Component name of [`AbilitySystemComponent`].
pub const ABILITY_SYSTEM: &str = "engine.AbilitySystem";
/// Asset kind of the definitions document.
pub const ASSET_KIND: &str = "gameplay";
/// Largest definitions document.
pub const MAX_DOCUMENT_BYTES: u64 = 1 << 20;

/// An ability granted at start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GrantedAbility {
    /// Ability ID.
    pub ability: String,
    /// Ability level.
    pub level: u32,
}

impl Default for GrantedAbility {
    fn default() -> Self {
        Self {
            ability: String::new(),
            level: 1,
        }
    }
}

/// An effect applied (by the entity to itself) at start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InitialEffect {
    /// Effect ID.
    pub effect: String,
    /// Effect level.
    pub level: u32,
}

impl Default for InitialEffect {
    fn default() -> Self {
        Self {
            effect: String::new(),
            level: 1,
        }
    }
}

/// Authored start state of an actor. The live attributes, tags and effects live in the
/// service, so this component never changes while the game runs; editing it at runtime
/// re-initialises the actor.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AbilitySystemComponent {
    /// Id of the `gameplay` asset.
    pub definitions: String,
    /// Attribute set names, in evaluation order.
    pub attribute_sets: Vec<String>,
    /// Initial base values overriding the definitions.
    pub attributes: BTreeMap<String, f32>,
    /// Abilities granted at the start.
    pub abilities: Vec<GrantedAbility>,
    /// Effects applied at the start.
    pub effects: Vec<InitialEffect>,
    /// Loose gameplay tags.
    pub tags: Vec<String>,
}

impl AbilitySystemComponent {
    /// The initial actor state.
    #[doc(hidden)]
    pub fn init(&self) -> ActorInit {
        ActorInit {
            sets: self.attribute_sets.clone(),
            attributes: self.attributes.clone(),
            abilities: self
                .abilities
                .iter()
                .map(|a| (a.ability.clone(), a.level))
                .collect(),
            tags: self.tags.clone(),
        }
    }
}

/// Catalog descriptor.
///
/// # Panics
/// Only if a built-in default value failed to serialize, a programming error.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub fn descriptor() -> ComponentDescriptor {
    let grant = |field: &str, what: &str| {
        json!({"type":"array","maxItems":64,"items":{"type":"object","additionalProperties":false,
            "required":[field],"properties":{
                field: {"type":"string","maxLength":64,"description":what},
                "level": {"type":"integer","minimum":1,"maximum":1000}}}})
    };
    ComponentDescriptor {
        name: ABILITY_SYSTEM.into(),
        version: 1,
        schema: json!({"type":"object","additionalProperties":false,"properties":{
            "definitions": {"type":"string","maxLength":128,
                "description":"Id of the gameplay asset holding attribute sets, effects and abilities."},
            "attribute_sets": {"type":"array","maxItems":16,"items":{"type":"string","maxLength":64}},
            "attributes": {"type":"object",
                "description":"Initial base values by attribute name (numbers)."},
            "abilities": grant("ability", "Granted ability name."),
            "effects": grant("effect", "Effect the entity applies to itself at start."),
            "tags": {"type":"array","maxItems":64,"items":{"type":"string","maxLength":128}}
        }}),
        defaults: serde_json::to_value(AbilitySystemComponent::default()).expect("defaults"),
        requires: vec![],
        entity_references: vec![],
        data_only: false,
    }
}

/// Loads and validates a `gameplay` asset.
///
/// # Errors
/// Unknown asset, wrong kind, oversize file or invalid definitions.
pub fn load_definitions(project: &Project, id: &str) -> Result<Arc<Library>> {
    project.require_asset(id, ASSET_KIND)?;
    let file = project.resolve_asset(id)?;
    let size = std::fs::metadata(&file)?.len();
    if size > MAX_DOCUMENT_BYTES {
        return Err(Error::new(
            "gameplay.definitions.invalid",
            format!("gameplay asset {id} exceeds {MAX_DOCUMENT_BYTES} bytes"),
        )
        .at(&file, ""));
    }
    let bytes = std::fs::read(&file)?;
    Definitions::from_json(&bytes).map_err(|m| {
        Error::new(
            "gameplay.definitions.invalid",
            format!("gameplay asset {id}: {m}"),
        )
        .at(&file, "")
    })
}

/// Scene checks: every `engine.AbilitySystem` names the same existing `gameplay` asset,
/// and its sets, attributes, abilities, effects and tags exist and are valid.
///
/// # Errors
/// Returns an error when a component is invalid or a referenced gameplay asset is missing or
/// invalid.
pub fn validate_scene(project: &Project, scene: &Scene) -> Result<()> {
    progression::validate_scene(project, scene)?;
    let mut definitions: Option<(String, Arc<Library>)> = None;
    for entity in &scene.entities {
        let Some(value) = entity.components.custom.get(ABILITY_SYSTEM) else {
            continue;
        };
        let component: AbilitySystemComponent = serde_json::from_value(value.data.clone())?;
        let invalid = |m: String| {
            Error::new(
                "gameplay.component.invalid",
                format!("entity {}: {m}", entity.id),
            )
        };
        if component.definitions.is_empty() {
            return Err(invalid("definitions must name a gameplay asset".into()));
        }
        let library = match &definitions {
            Some((id, _)) if *id != component.definitions => {
                return Err(Error::new(
                    "gameplay.definitions.mixed",
                    format!(
                        "entity {}: every engine.AbilitySystem of a scene must use one gameplay asset ({id} and {})",
                        entity.id, component.definitions
                    ),
                ));
            }
            Some((_, library)) => library.clone(),
            None => {
                let library = load_definitions(project, &component.definitions)?;
                definitions = Some((component.definitions.clone(), library.clone()));
                library
            }
        };
        let mut probe = AbilitySystem::new(library.clone());
        probe
            .add_actor(1, &component.init())
            .map_err(|e| invalid(e.into()))?;
        for effect in &component.effects {
            if library.effect(&effect.effect).is_none() || effect.level == 0 {
                return Err(invalid(format!(
                    "unknown initial effect {:?} or level 0",
                    effect.effect
                )));
            }
        }
    }
    Ok(())
}
