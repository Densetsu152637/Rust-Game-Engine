//! Declarative authoring schemas and typed native ECS adapters.
use crate::{Error, Result};
use bevy_ecs::prelude::*;
use engine_core::EngineApp;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::BTreeMap;

/// A custom component value as authored: a version and free-form JSON data.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CustomValue {
    /// Must equal the declared component version.
    pub version: u32,
    /// The component's data, checked against the declared schema.
    pub data: Value,
}
/// The declaration of a custom component type.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ComponentDescriptor {
    /// Namespaced name, such as `game.Health`.
    pub name: String,
    /// Version values must carry; positive.
    pub version: u32,
    /// JSON Schema subset the data must satisfy.
    pub schema: Value,
    /// A value that satisfies the schema.
    pub defaults: Value,
    /// Names of components that must also be present on the entity.
    #[serde(default)]
    pub requires: Vec<String>,
    /// JSON pointers to string fields that hold entity IDs.
    #[serde(default)]
    pub entity_references: Vec<String>,
    /// Whether the component is stored as JSON only, without a native Rust adapter.
    #[serde(default)]
    pub data_only: bool,
}
/// Every known custom component, by name: the engine's feature components and the project's.
#[derive(Clone, Debug, Default)]
pub struct ComponentCatalog(pub BTreeMap<String, ComponentDescriptor>);
fn invalid(message: impl Into<String>) -> Error {
    Error::new("component.schema.invalid", message)
}
impl ComponentCatalog {
    /// Builds the catalog from the engine's built-in descriptors plus the project's `descriptors`.
    ///
    /// # Errors
    ///
    /// `component.schema.invalid` for more than 256 project types, a project name in the
    /// `engine.` namespace, a bad or duplicate name, a zero version, an unsupported schema,
    /// defaults that do not satisfy it, or bad entity references.
    ///
    /// # Panics
    /// Only if a built-in default value of a component descriptor failed to serialize, a
    /// programming error.
    pub fn new(descriptors: Vec<ComponentDescriptor>) -> Result<Self> {
        if descriptors.len() > 256 {
            return Err(invalid("At most 256 custom component types"));
        }
        if descriptors.iter().any(|d| d.name.starts_with("engine.")) {
            return Err(invalid(
                "The engine namespace is reserved for built-in components",
            ));
        }
        let mut result = Self::default();
        for d in crate::simulation::descriptors::component_descriptors()
            .into_iter()
            .chain(crate::world::descriptors::component_descriptors())
            .chain(crate::lighting2d::descriptors())
            .chain(crate::ui_tree::style_schema::descriptors())
            .chain([
                crate::accessibility::component::descriptor(),
                crate::captions::component::descriptor(),
                crate::video::component::descriptor(),
                crate::sequencer::component::descriptor(),
                crate::world_text::component::descriptor(),
                crate::xr::component::descriptor(),
            ])
            .chain(crate::acoustics::descriptors::descriptors())
            .chain(crate::ai::document::descriptors())
            .chain(crate::scripting::component::descriptors())
            .chain(crate::networking::replica::descriptors())
            .chain(descriptors)
        {
            if d.name.len() > 128
                || !d.name.contains('.')
                || d.name
                    .chars()
                    .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
                || d.version == 0
            {
                return Err(invalid(
                    "Custom names must be namespaced identifiers and versions positive",
                ));
            }
            check_schema(&d.schema, 0)?;
            validate_value(&d.schema, &d.defaults, 0)?;
            if d.entity_references.len() > 64
                || d.entity_references.iter().any(|p| !p.starts_with('/'))
            {
                return Err(invalid("Entity references must be JSON pointers"));
            }
            if result.0.insert(d.name.clone(), d).is_some() {
                return Err(invalid("Duplicate custom component name"));
            }
        }
        Ok(result)
    }
    /// Checks `value` against the schema and feature rules of the component `name`.
    ///
    /// # Errors
    ///
    /// `component.schema.invalid` for an unknown component, a wrong version, data over 64 KiB or
    /// data that breaks the schema; `project.document.malformed` when the data does not
    /// deserialize; or the diagnostic of the component's feature validator.
    pub fn validate(&self, name: &str, value: &CustomValue) -> Result<()> {
        let descriptor = self
            .0
            .get(name)
            .ok_or_else(|| invalid(format!("Unknown component {name}")))?;
        if value.version != descriptor.version {
            return Err(invalid(format!("Unsupported {name} version")));
        }
        if serde_json::to_vec(&value.data)?.len() > 65536 {
            return Err(invalid("Component exceeds 64KiB"));
        }
        validate_value(&descriptor.schema, &value.data, 0)?;
        crate::ui_tree::style_schema::validate_component(name, &value.data)?;
        crate::accessibility::component::validate_component(name, &value.data)?;
        crate::captions::component::validate_component(name, &value.data)?;
        crate::sequencer::component::validate_component(name, &value.data)?;
        if name == crate::video::component::VIDEO_PLAYER_COMPONENT {
            serde_json::from_value::<crate::video::component::VideoPlayerComponent>(
                value.data.clone(),
            )?
            .validate()?;
        }
        if name == crate::world_text::component::WORLD_TEXT_COMPONENT {
            serde_json::from_value::<crate::world_text::component::WorldText>(value.data.clone())?
                .validate()?;
        }
        if name == crate::xr::component::XR_SETTINGS_COMPONENT {
            serde_json::from_value::<crate::xr::component::XrSettings>(value.data.clone())?
                .validate()?;
        }
        crate::acoustics::components::validate_component(name, &value.data)?;
        crate::networking::components::validate_component(name, &value.data)?;
        crate::lighting2d::validate_component(name, &value.data)?;
        Ok(())
    }
    /// Checks every custom component of `entity`, its required components and its entity
    /// references within `scene`.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::validate`], `component.schema.invalid` for a missing required
    /// component or a bad entity reference, and `project.document.malformed` when the built-in
    /// components do not serialize.
    pub fn validate_entity(&self, scene: &crate::Scene, entity: &crate::SceneEntity) -> Result<()> {
        let serialized = serde_json::to_value(&entity.components)?;
        for (name, value) in &entity.components.custom {
            self.validate(name, value)?;
            let descriptor = &self.0[name];
            for required in &descriptor.requires {
                if !entity.components.custom.contains_key(required)
                    && serialized.get(required).is_none()
                {
                    return Err(invalid(format!("{name} requires {required}")));
                }
            }
            for pointer in &descriptor.entity_references {
                if let Some(reference) = value.data.pointer(pointer).filter(|v| !v.is_null()) {
                    let id = reference
                        .as_str()
                        .ok_or_else(|| invalid("Entity reference must be a string"))?;
                    // The empty string is the schema-friendly "no reference" of string fields
                    // (`engine.Foliage.terrain`, `engine.LargeWorld.anchor`, ...).
                    if !id.is_empty() && !scene.entities.iter().any(|e| e.id == id) {
                        return Err(invalid(format!("Unknown entity reference {id}")));
                    }
                }
            }
        }
        Ok(())
    }
}
fn check_schema(schema: &Value, depth: usize) -> Result<()> {
    if depth > 16 {
        return Err(invalid("Schema nesting exceeds 16"));
    }
    let object = schema
        .as_object()
        .ok_or_else(|| invalid("Schema must be an object"))?;
    for key in object.keys() {
        if ![
            "type",
            "properties",
            "required",
            "additionalProperties",
            "items",
            "minItems",
            "maxItems",
            "minimum",
            "maximum",
            "minLength",
            "maxLength",
            "enum",
            "description",
            "default",
        ]
        .contains(&key.as_str())
        {
            return Err(invalid(format!("Unsupported schema keyword {key}")));
        }
    }
    let kind = schema
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("Schema requires type"))?;
    if ![
        "object", "array", "string", "number", "integer", "boolean", "null",
    ]
    .contains(&kind)
    {
        return Err(invalid("Unsupported schema type"));
    }
    if let Some(properties) = schema.get("properties") {
        for value in properties
            .as_object()
            .ok_or_else(|| invalid("properties must be an object"))?
            .values()
        {
            check_schema(value, depth + 1)?;
        }
    }
    if let Some(items) = schema.get("items") {
        check_schema(items, depth + 1)?;
    }
    if let Some(required) = schema.get("required") {
        let values = required
            .as_array()
            .ok_or_else(|| invalid("required must be an array"))?;
        if values.iter().any(|v| v.as_str().is_none()) {
            return Err(invalid("required entries must be strings"));
        }
    }
    if schema
        .get("additionalProperties")
        .is_some_and(|v| !v.is_boolean())
    {
        return Err(invalid("additionalProperties must be boolean"));
    }
    for key in ["minItems", "maxItems", "minLength", "maxLength"] {
        if schema.get(key).is_some_and(|v| v.as_u64().is_none()) {
            return Err(invalid(format!("{key} must be nonnegative integer")));
        }
    }
    for key in ["minimum", "maximum"] {
        if schema.get(key).is_some_and(|v| !v.is_number()) {
            return Err(invalid(format!("{key} must be number")));
        }
    }
    if schema
        .get("enum")
        .is_some_and(|v| v.as_array().is_none_or(Vec::is_empty))
    {
        return Err(invalid("enum must be nonempty array"));
    }
    Ok(())
}
fn validate_value(schema: &Value, value: &Value, depth: usize) -> Result<()> {
    if depth > 32 {
        return Err(invalid("Value nesting exceeds 32"));
    }
    let valid = match schema["type"].as_str().unwrap_or("") {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    };
    if !valid {
        return Err(invalid("Component field has incorrect type"));
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array)
        && !values.contains(value)
    {
        return Err(invalid("Value not in enum"));
    }
    if let Some(object) = value.as_object() {
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for key in required {
                if !object.contains_key(key.as_str().unwrap_or("")) {
                    return Err(invalid(format!("Missing field {key}")));
                }
            }
        }
        for (key, value) in object {
            if let Some(child) = schema.get("properties").and_then(|v| v.get(key)) {
                validate_value(child, value, depth + 1)?;
            } else if schema.get("additionalProperties").and_then(Value::as_bool) == Some(false) {
                return Err(invalid(format!("Unknown field {key}")));
            }
        }
    }
    if let Some(values) = value.as_array() {
        bound(schema, "minItems", "maxItems", values.len() as f64)?;
        if let Some(items) = schema.get("items") {
            for value in values {
                validate_value(items, value, depth + 1)?;
            }
        }
    }
    if let Some(text) = value.as_str() {
        bound(
            schema,
            "minLength",
            "maxLength",
            text.chars().count() as f64,
        )?;
    }
    if let Some(number) = value.as_f64() {
        bound(schema, "minimum", "maximum", number)?;
    }
    Ok(())
}
fn bound(schema: &Value, min: &str, max: &str, value: f64) -> Result<()> {
    if schema
        .get(min)
        .and_then(Value::as_f64)
        .is_some_and(|n| value < n)
        || schema
            .get(max)
            .and_then(Value::as_f64)
            .is_some_and(|n| value > n)
    {
        return Err(invalid("Component field outside bounds"));
    }
    Ok(())
}

/// The custom component values of one runtime entity, by name.
#[derive(Component, Clone, Debug, Default)]
pub struct DynamicComponents(pub BTreeMap<String, CustomValue>);
/// A validated native component write, applied later to one entity.
#[doc(hidden)]
pub type PreparedApply = Box<dyn FnOnce(&mut World, Entity) + Send + Sync>;
#[derive(Clone, Copy)]
pub(crate) struct ComponentAdapter {
    /// Component format version.
    pub version: u32,
    type_id: std::any::TypeId,
    insert: fn(&mut World, Entity, &Value) -> Result<()>,
    prepare: fn(&Value) -> Result<PreparedApply>,
    encode: fn(&World, Entity) -> Result<Option<Value>>,
}
#[derive(Resource, Default)]
pub(crate) struct ComponentRegistry(pub BTreeMap<String, ComponentAdapter>);
/// Registers `T` as the native adapter of the declared component `name`.
///
/// # Errors
///
/// `component.schema.invalid` when the app has no project, the component is undeclared,
/// `version` differs, it is data-only, or the name or type already has an adapter.
pub fn register_component<T>(app: &mut EngineApp, name: &str, version: u32) -> Result<()>
where
    T: Component + Serialize + DeserializeOwned,
{
    let project = app
        .world()
        .get_resource::<crate::runtime::ProjectResource>()
        .ok_or_else(|| invalid("Runtime project unavailable"))?;
    let d = project
        .0
        .component_catalog
        .0
        .get(name)
        .ok_or_else(|| invalid(format!("Undeclared component {name}")))?;
    if d.version != version || d.data_only {
        return Err(invalid(
            "Adapter version or storage mode disagrees with descriptor",
        ));
    }
    if !app.world().contains_resource::<ComponentRegistry>() {
        app.world_mut()
            .insert_resource(ComponentRegistry::default());
    }
    let mut registry = app.world_mut().resource_mut::<ComponentRegistry>();
    if registry.0.contains_key(name)
        || registry
            .0
            .values()
            .any(|a| a.type_id == std::any::TypeId::of::<T>())
    {
        return Err(invalid("Component adapter already registered"));
    }
    registry.0.insert(
        name.into(),
        ComponentAdapter {
            version,
            type_id: std::any::TypeId::of::<T>(),
            insert: |world, entity, value| {
                let value: T = serde_json::from_value(value.clone())?;
                world.entity_mut(entity).insert(value);
                Ok(())
            },
            prepare: |value| {
                let value: T = serde_json::from_value(value.clone())?;
                Ok(Box::new(move |world, entity| {
                    world.entity_mut(entity).insert(value);
                }))
            },
            encode: |world, entity| {
                world
                    .get::<T>(entity)
                    .map(serde_json::to_value)
                    .transpose()
                    .map_err(Into::into)
            },
        },
    );
    Ok(())
}
/// Fills `world` entities with their custom components.
///
/// # Errors
/// Returns `component.schema.invalid` or the adapter's error when a component cannot be applied.
#[doc(hidden)]
pub fn hydrate(world: &mut World, scene: &crate::Scene, catalog: &ComponentCatalog) -> Result<()> {
    for authored in &scene.entities {
        let entity = crate::services::find_entity(world, &authored.id)
            .ok_or_else(|| invalid("Missing authored entity"))?;
        for (name, value) in &authored.components.custom {
            catalog.validate(name, value)?;
            if catalog.0[name].data_only {
                continue;
            }
            let adapter = world
                .get_resource::<ComponentRegistry>()
                .and_then(|r| r.0.get(name))
                .copied()
                .ok_or_else(|| invalid(format!("No native adapter for {name}")))?;
            if adapter.version != value.version {
                return Err(invalid("Native adapter version mismatch"));
            }
            (adapter.insert)(world, entity, &value.data)?;
        }
    }
    Ok(())
}
/// Writes one component's data: through its native adapter, or into the dynamic
/// storage of a data-only component. The value is validated against the catalog.
#[doc(hidden)]
pub enum PreparedComponentWrite {
    /// A data-only component, stored in the entity's [`DynamicComponents`].
    DataOnly {
        /// The entity written to.
        entity: Entity,
        /// Component name.
        name: String,
        /// The validated value.
        value: CustomValue,
    },
    /// A component with a native adapter.
    Native {
        /// The entity written to.
        entity: Entity,
        /// Inserts the decoded component.
        apply: PreparedApply,
    },
}

impl PreparedComponentWrite {
    /// Writes the prepared component to the entity.
    ///
    /// # Panics
    /// When the entity of the write no longer exists.
    #[doc(hidden)]
    pub fn apply(self, world: &mut World) {
        match self {
            Self::DataOnly {
                entity,
                name,
                value,
            } => {
                #[allow(clippy::expect_used)]
                // Invariant: `prepare_component_write` prevalidates the dynamic storage.
                world
                    .entity_mut(entity)
                    .get_mut::<DynamicComponents>()
                    .expect("prevalidated dynamic storage")
                    .0
                    .insert(name, value);
            }
            Self::Native { entity, apply } => apply(world, entity),
        }
    }
}

/// Validates a component write before applying it.
///
/// # Errors
/// Returns the catalog's error when the component or its data is rejected.
#[doc(hidden)]
pub fn prepare_component_write(
    world: &World,
    entity: Entity,
    name: &str,
    value: CustomValue,
) -> Result<PreparedComponentWrite> {
    if world.get_entity(entity).is_err() {
        return Err(invalid("Entity no longer exists"));
    }
    let project = world
        .get_resource::<crate::runtime::ProjectResource>()
        .ok_or_else(|| invalid("Runtime project unavailable"))?
        .0
        .clone();
    project.component_catalog.validate(name, &value)?;
    if project.component_catalog.0[name].data_only {
        world
            .get::<DynamicComponents>(entity)
            .ok_or_else(|| invalid(format!("Entity has no dynamic storage for {name}")))?;
        return Ok(PreparedComponentWrite::DataOnly {
            entity,
            name: name.to_owned(),
            value,
        });
    }
    let adapter = world
        .get_resource::<ComponentRegistry>()
        .and_then(|r| r.0.get(name))
        .copied()
        .ok_or_else(|| invalid(format!("No native adapter for {name}")))?;
    Ok(PreparedComponentWrite::Native {
        entity,
        apply: (adapter.prepare)(&value.data)?,
    })
}

/// The custom components of the world's entities.
///
/// # Errors
/// Returns the catalog's error when a component cannot be read back.
#[doc(hidden)]
pub fn snapshot(world: &World, entity: Entity) -> Result<BTreeMap<String, CustomValue>> {
    let mut values = world
        .get::<DynamicComponents>(entity)
        .map(|d| d.0.clone())
        .unwrap_or_default();
    if let Some(registry) = world.get_resource::<ComponentRegistry>() {
        for (name, adapter) in &registry.0 {
            if let Some(data) = (adapter.encode)(world, entity)? {
                values.insert(
                    name.clone(),
                    CustomValue {
                        version: adapter.version,
                        data,
                    },
                );
            } else {
                values.remove(name);
            }
        }
    }
    if let Some(project) = world.get_resource::<crate::runtime::ProjectResource>() {
        for (name, value) in &values {
            project.0.component_catalog.validate(name, value)?;
        }
    }
    Ok(values)
}
