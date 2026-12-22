//! The authored `engine.EnvironmentQueries` component.
use crate::{ComponentDescriptor, Error, Result};
use bevy_ecs::prelude::Component;
use engine_ai::env_query::QueryTemplate;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Component name of [`EnvironmentQueries`].
pub const ENVIRONMENT_QUERIES: &str = "engine.EnvironmentQueries";
/// Templates one component may carry.
pub const MAX_TEMPLATES: usize = 32;

/// Query templates available to the whole scene (names are unique scene-wide).
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvironmentQueries {
    /// The queries.
    pub queries: Vec<QueryTemplate>,
}

impl EnvironmentQueries {
    pub(crate) fn check(&self) -> Result<()> {
        if self.queries.len() > MAX_TEMPLATES {
            return Err(Error::new(
                "env_query.value.invalid",
                format!("more than {MAX_TEMPLATES} query templates"),
            ));
        }
        let mut names = std::collections::BTreeSet::new();
        for template in &self.queries {
            template.validate().map_err(|m| {
                Error::new(
                    "env_query.value.invalid",
                    format!("query {:?}: {m}", template.name),
                )
            })?;
            if !names.insert(template.name.as_str()) {
                return Err(Error::new(
                    "env_query.duplicate",
                    format!("query name {:?} repeats", template.name),
                ));
            }
        }
        Ok(())
    }
}

/// Catalog descriptor.
///
/// # Panics
/// Only if a built-in default value failed to serialize, a programming error.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub fn descriptor() -> ComponentDescriptor {
    ComponentDescriptor {
        name: ENVIRONMENT_QUERIES.into(),
        version: 1,
        schema: json!({"type":"object","additionalProperties":false,"properties":{
            "queries": {"type":"array","maxItems":MAX_TEMPLATES,
                "description":"Query templates: {name, generator, tests, select, project_to_navmesh, snap_distance, navmesh}. See docs/ai-environment-queries.md.",
                "items":{"type":"object"}}
        }}),
        defaults: serde_json::to_value(EnvironmentQueries::default()).expect("finite defaults"),
        requires: vec![],
        entity_references: vec![],
        data_only: false,
    }
}
