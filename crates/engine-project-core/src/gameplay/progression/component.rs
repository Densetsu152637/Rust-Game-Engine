//! The authored inventory, quest log and dialogue components, their descriptors and
//! scene checks.
use crate::{
    ComponentDescriptor, Error, Project, Result, Scene, gameplay::component::load_definitions,
};
use bevy_ecs::prelude::Component;
use engine_gameplay::{
    dialogue::{self, Dialogue},
    inventory::{Capacity, Container, Equipment, EquipmentSlotDef, ItemTable},
    quest::QuestTable,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// Component name of [`InventoryComponent`].
pub const INVENTORY: &str = "engine.Inventory";
/// Component name of [`QuestLogComponent`].
pub const QUEST_LOG: &str = "engine.QuestLog";
/// Component name of [`DialogueParticipantComponent`].
pub const DIALOGUE_PARTICIPANT: &str = "engine.DialogueParticipant";

/// An item the inventory starts with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitialItem {
    /// Item ID.
    pub item: String,
    /// Number of items.
    pub count: u32,
}

/// Authored inventory.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InventoryComponent {
    /// Id of the `gameplay` asset holding `items`.
    pub definitions: String,
    /// Capacity limits.
    pub capacity: Capacity,
    /// Items held at the start.
    pub items: Vec<InitialItem>,
    /// Equipment slots.
    pub equipment: Vec<EquipmentSlotDef>,
}

/// Authored quest log.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuestLogComponent {
    /// Id of the `gameplay` asset holding `quests`.
    pub definitions: String,
    /// Quests started when the log is created.
    pub start: Vec<String>,
    /// Flags set when the log is created.
    pub flags: Vec<String>,
}

/// An NPC that can talk.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DialogueParticipantComponent {
    /// Id of a `graph` asset of kind `dialogue`.
    pub graph: String,
    /// Optional `gameplay` asset: when set, the quests and items the dialogue names must
    /// exist in it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub definitions: Option<String>,
}

fn arr(items: Value, max: u32) -> Value {
    json!({"type":"array","maxItems":max,"items":items})
}

/// Catalog descriptors of the three components.
///
/// # Panics
/// Only if a built-in default value failed to serialize, a programming error.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub fn descriptors() -> Vec<ComponentDescriptor> {
    let text = |max: u32| json!({"type":"string","maxLength":max});
    vec![
        ComponentDescriptor {
            name: INVENTORY.into(),
            version: 1,
            schema: json!({"type":"object","additionalProperties":false,"properties":{
                "definitions": {"type":"string","maxLength":128,
                    "description":"Id of the gameplay asset holding the item definitions."},
                "capacity": {"type":"object","additionalProperties":false,"properties":{
                    "slots": {"type":"integer","minimum":1,"maximum":256},
                    "max_weight": {"type":"number","minimum":0,
                        "description":"Largest total weight; 0 is unlimited."}}},
                "items": arr(json!({"type":"object","additionalProperties":false,
                    "required":["item","count"],"properties":{
                        "item": text(64),
                        "count": {"type":"integer","minimum":1}}}), 256),
                "equipment": arr(json!({"type":"object","additionalProperties":false,
                    "required":["name","tag"],"properties":{"name": text(64),"tag": text(64)}}), 16)
            }}),
            defaults: serde_json::to_value(InventoryComponent::default()).expect("defaults"),
            requires: vec![],
            entity_references: vec![],
            data_only: false,
        },
        ComponentDescriptor {
            name: QUEST_LOG.into(),
            version: 1,
            schema: json!({"type":"object","additionalProperties":false,"properties":{
                "definitions": {"type":"string","maxLength":128,
                    "description":"Id of the gameplay asset holding the quest definitions."},
                "start": arr(text(64), 64),
                "flags": arr(text(64), 64)
            }}),
            defaults: serde_json::to_value(QuestLogComponent::default()).expect("defaults"),
            requires: vec![],
            entity_references: vec![],
            data_only: false,
        },
        ComponentDescriptor {
            name: DIALOGUE_PARTICIPANT.into(),
            version: 1,
            schema: json!({"type":"object","additionalProperties":false,"properties":{
                "graph": {"type":"string","maxLength":128,
                    "description":"Id of a graph asset of kind dialogue."},
                "definitions": {"type":"string","maxLength":128,
                    "description":"Optional gameplay asset the dialogue's quests and items are checked against."}
            }}),
            defaults: serde_json::to_value(DialogueParticipantComponent::default())
                .expect("defaults"),
            requires: vec![],
            entity_references: vec![],
            data_only: false,
        },
    ]
}

/// An inventory built from its component: the checked start state the service then runs.
#[doc(hidden)]
pub struct InvState {
    /// The authored component.
    pub config: InventoryComponent,
    /// Item definitions.
    pub table: Arc<ItemTable>,
    /// Held items.
    pub container: Container,
    /// Equipped items.
    pub equipment: Equipment,
    /// Effect handle per equipment slot.
    pub effects: BTreeMap<String, engine_gameplay::ability::EffectHandle>,
}

/// An error about the progression data of an entity.
#[doc(hidden)]
pub fn invalid(entity: &str, message: impl std::fmt::Display) -> Error {
    Error::new(
        "progression.component.invalid",
        format!("entity {entity}: {message}"),
    )
}

/// Builds the runtime inventory of an entity.
///
/// # Errors
/// Returns `progression.component.invalid` when the items or equipment do not fit, or the item data
/// fails to load.
#[doc(hidden)]
pub fn build_inventory(
    project: &Project,
    entity: &str,
    config: &InventoryComponent,
) -> Result<InvState> {
    if config.definitions.is_empty() {
        return Err(invalid(entity, "definitions must name a gameplay asset"));
    }
    config.capacity.validate().map_err(|m| invalid(entity, m))?;
    let library = load_definitions(project, &config.definitions)?;
    let table =
        Arc::new(ItemTable::new(&library.definitions().items).map_err(|m| invalid(entity, m))?);
    let mut container = Container::new(config.capacity);
    for initial in &config.items {
        container
            .add(&table, &initial.item, initial.count)
            .map_err(|e| {
                invalid(
                    entity,
                    format!("initial item {:?}: {}", initial.item, e.code()),
                )
            })?;
    }
    let equipment = Equipment::new(config.equipment.clone()).map_err(|m| invalid(entity, m))?;
    Ok(InvState {
        config: config.clone(),
        table,
        container,
        equipment,
        effects: BTreeMap::new(),
    })
}

/// Loads and compiles the dialogue asset `id`.
///
/// # Errors
/// Returns the asset lookup and load errors, and the graph compile errors.
#[doc(hidden)]
pub fn compile_dialogue(project: &Project, id: &str) -> Result<Dialogue> {
    let document = crate::graphs::load_graph(project, id)?;
    if document.kind != dialogue::KIND {
        return Err(Error::new(
            "dialogue.graph.kind",
            format!(
                "graph asset {id} is a {} graph, not a dialogue",
                document.kind
            ),
        ));
    }
    dialogue::compile(&document).map_err(|d| crate::graphs::into_error(d, &project.assets[id].path))
}

/// Scene checks: assets exist and compile, initial items fit, quests start, dialogues
/// reference known quests and items.
///
/// # Errors
/// Returns an error when a component is invalid or an item, quest or dialogue reference does not
/// resolve.
pub fn validate_scene(project: &Project, scene: &Scene) -> Result<()> {
    for entity in &scene.entities {
        let custom = &entity.components.custom;
        if let Some(value) = custom.get(INVENTORY) {
            let config: InventoryComponent = serde_json::from_value(value.data.clone())?;
            build_inventory(project, &entity.id, &config)?;
        }
        if let Some(value) = custom.get(QUEST_LOG) {
            let config: QuestLogComponent = serde_json::from_value(value.data.clone())?;
            if config.definitions.is_empty() {
                return Err(invalid(
                    &entity.id,
                    "definitions must name a gameplay asset",
                ));
            }
            let lib = load_definitions(project, &config.definitions)?;
            let table = QuestTable::new(&lib.definitions().quests);
            for quest in &config.start {
                if table.get(quest).is_none() {
                    return Err(invalid(&entity.id, format!("unknown quest {quest:?}")));
                }
            }
        }
        if let Some(value) = custom.get(DIALOGUE_PARTICIPANT) {
            let config: DialogueParticipantComponent = serde_json::from_value(value.data.clone())?;
            if config.graph.is_empty() {
                return Err(invalid(&entity.id, "graph must name a dialogue asset"));
            }
            project.require_asset(&config.graph, "graph")?;
            let dialogue = compile_dialogue(project, &config.graph)?;
            if let Some(id) = &config.definitions {
                let lib = load_definitions(project, id)?;
                let defs = lib.definitions();
                for quest in dialogue.quests() {
                    if !defs.quests.iter().any(|q| &q.id == quest) {
                        return Err(Error::new(
                            "dialogue.reference.unknown",
                            format!(
                                "entity {}: dialogue {} names unknown quest {quest:?}",
                                entity.id, config.graph
                            ),
                        ));
                    }
                }
                for item in dialogue.items() {
                    if !defs.items.iter().any(|i| &i.id == item) {
                        return Err(Error::new(
                            "dialogue.reference.unknown",
                            format!(
                                "entity {}: dialogue {} names unknown item {item:?}",
                                entity.id, config.graph
                            ),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}
