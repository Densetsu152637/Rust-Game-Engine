//! The authored `engine.NetworkReplica` component and the descriptors of every network
//! component.
use crate::ComponentDescriptor;
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};

pub const REPLICA_COMPONENT: &str = "engine.NetworkReplica";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplicaAuthority {
    Server,
    Remote,
}

/// Explicit pose authority. Remote entities must be root-level, script-free templates.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkReplica {
    pub authority: ReplicaAuthority,
}

pub fn descriptor() -> ComponentDescriptor {
    ComponentDescriptor {
        name: REPLICA_COMPONENT.into(),
        version: 1,
        schema: serde_json::json!({"type":"object", "properties":{"authority":{"type":"string","enum":["server","remote"]}},"required":["authority"],"additionalProperties":false}),
        defaults: serde_json::json!({"authority":"server"}),
        requires: vec!["Transform".into()],
        entity_references: vec![],
        data_only: false,
    }
}
/// Descriptors of every network component, chained into the component catalog.
pub fn descriptors() -> Vec<ComponentDescriptor> {
    let mut all = vec![descriptor()];
    all.extend(super::components::descriptors());
    all
}
