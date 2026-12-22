//! The authored `engine.SmartObject` component.
use crate::{ComponentDescriptor, Error, Result};
use bevy_ecs::prelude::Component;
use engine_ai::smart_object::{ObjectDef, SlotDef};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Component name of [`SmartObject`].
pub const SMART_OBJECT: &str = "engine.SmartObject";

/// Slots users can claim on an entity.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SmartObject {
    /// Whether the object can be used.
    pub enabled: bool,
    /// Seconds a claim may wait for its occupation (0: never expires).
    pub claim_timeout: f32,
    /// Interaction slots.
    pub slots: Vec<SlotDef>,
}

impl Default for SmartObject {
    fn default() -> Self {
        Self {
            enabled: true,
            claim_timeout: 10.0,
            slots: Vec::new(),
        }
    }
}

impl SmartObject {
    /// The `engine-ai` definition.
    #[doc(hidden)]
    pub fn def(&self) -> ObjectDef {
        ObjectDef {
            slots: self.slots.clone(),
            claim_timeout: self.claim_timeout,
        }
    }
    /// Checks the object definition.
    ///
    /// # Errors
    /// Returns an error when the object is invalid.
    #[doc(hidden)]
    pub fn check(&self) -> Result<()> {
        self.def()
            .validate()
            .map_err(|m| Error::new("smart_object.value.invalid", m))
    }
}

/// Catalog descriptor.
///
/// # Panics
/// Only if a built-in default value failed to serialize, a programming error.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub fn descriptor() -> ComponentDescriptor {
    ComponentDescriptor {
        name: SMART_OBJECT.into(),
        version: 1,
        schema: json!({"type":"object","additionalProperties":false,"properties":{
            "enabled": {"type":"boolean"},
            "claim_timeout": {"type":"number","minimum":0,"maximum":3600,
                "description":"Seconds a claim may wait for its occupation; 0 never expires."},
            "slots": {"type":"array","maxItems":engine_ai::smart_object::MAX_SLOTS,"items":{
                "type":"object","additionalProperties":false,"properties":{
                    "name": {"type":"string","minLength":1,"maxLength":64},
                    "offset": {"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3,
                        "description":"Position relative to the entity transform."},
                    "tags": {"type":"array","maxItems":engine_ai::smart_object::MAX_TAGS,
                        "items":{"type":"string","maxLength":64}},
                    "behavior": {"type":"string","maxLength":128,
                        "description":"Id of the behaviour the user runs at the slot."}}}}
        }}),
        defaults: serde_json::to_value(SmartObject::default()).expect("finite defaults"),
        requires: vec![],
        entity_references: vec![],
        data_only: false,
    }
}
