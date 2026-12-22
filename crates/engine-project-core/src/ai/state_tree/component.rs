//! The authored `engine.StateTreeAgent` component and its scene checks.
use crate::{Error, Project, Result, Scene};
use bevy_ecs::prelude::*;
use engine_ai::{Blackboard, state_tree::StateTree};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// Catalog name of the component.
pub const STATE_TREE_AGENT: &str = "engine.StateTreeAgent";
/// Most blackboard overrides one agent may carry.
pub const MAX_OVERRIDES: usize = 64;
/// Host inputs `copy_evaluator` nodes may read.
pub const INPUTS: [&str; 2] = ["self.position", "time.seconds"];
/// Catalog name of the navigation agent component `move_to` drives.
const NAVIGATION_AGENT: &str = "engine.NavigationAgent";

/// Runs a `state_tree` graph asset on an entity.
///
/// Authored data only: the live active states, blackboard and transition log live
/// in the runtime service, so snapshots of this component never change while the
/// game runs.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StateTreeAgent {
    /// Asset id of a `graph` asset of kind `state_tree`.
    pub graph: String,
    /// Initial blackboard values by key, overriding the graph variable defaults.
    pub blackboard: BTreeMap<String, Value>,
    /// Seconds between tree ticks; 0 ticks every runtime tick.
    pub tick_interval: f32,
    /// A disabled agent runs nothing; enabling it starts the tree afresh.
    pub enabled: bool,
    /// Mixed into every transition's delay-variance stream, so agents sharing a
    /// graph differ.
    pub seed: u64,
    /// Navigation mesh asset `move_to` uses when the entity's
    /// `engine.NavigationAgent` does not name one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navmesh: Option<String>,
}

impl Default for StateTreeAgent {
    fn default() -> Self {
        Self {
            graph: String::new(),
            blackboard: BTreeMap::new(),
            tick_interval: 0.0,
            enabled: true,
            seed: 0,
            navmesh: None,
        }
    }
}

impl StateTreeAgent {
    /// Whether a change from `self` to `next` needs a fresh tree (as opposed to
    /// only a different tick interval).
    #[doc(hidden)]
    pub fn needs_restart(&self, next: &Self) -> bool {
        self.graph != next.graph
            || self.blackboard != next.blackboard
            || self.seed != next.seed
            || self.navmesh != next.navmesh
            || self.enabled != next.enabled
    }

    /// Checks the fields that need no project context.
    ///
    /// # Errors
    /// Returns an error when the agent's shape is invalid.
    #[doc(hidden)]
    pub fn check_shape(&self) -> Result<()> {
        if self.graph.is_empty() {
            return Err(Error::new(
                "state_tree.graph.missing",
                "engine.StateTreeAgent needs a graph asset id",
            ));
        }
        if self.blackboard.len() > MAX_OVERRIDES {
            return Err(Error::new(
                "state_tree.blackboard.invalid",
                format!("more than {MAX_OVERRIDES} blackboard overrides"),
            ));
        }
        if !self.tick_interval.is_finite() || !(0.0..=3600.0).contains(&self.tick_interval) {
            return Err(Error::new(
                "state_tree.tick_interval.invalid",
                "tick_interval must be 0 to 3600 seconds",
            ));
        }
        Ok(())
    }
}

/// Catalog descriptor: JSON schema and defaults.
///
/// # Panics
/// Only if a built-in default value failed to serialize, a programming error.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub fn descriptor() -> crate::ComponentDescriptor {
    crate::ComponentDescriptor {
        name: STATE_TREE_AGENT.into(),
        version: 1,
        schema: json!({
            "type": "object",
            "required": ["graph"],
            "additionalProperties": false,
            "properties": {
                "graph": {"type": "string", "maxLength": 128,
                    "description": "Asset id of a graph asset of kind state_tree."},
                "blackboard": {"type": "object",
                    "description": "Initial blackboard values by key, typed by the graph variables."},
                "tick_interval": {"type": "number", "minimum": 0, "maximum": 3600,
                    "description": "Seconds between tree ticks; 0 ticks every runtime tick."},
                "enabled": {"type": "boolean"},
                "seed": {"type": "integer", "minimum": 0,
                    "description": "Mixed into every transition's delay-variance stream."},
                "navmesh": {"type": "string", "maxLength": 128,
                    "description": "Navigation asset for move_to when the NavigationAgent has none."}
            }
        }),
        defaults: serde_json::to_value(StateTreeAgent::default()).expect("finite builtin defaults"),
        requires: vec![],
        entity_references: vec![],
        data_only: false,
    }
}

/// Compiles the `state_tree` graph asset `id`.
///
/// # Errors
/// The asset lookup, read and graph compilation errors.
#[doc(hidden)]
pub fn compile_graph(project: &Project, id: &str) -> Result<Arc<StateTree>> {
    let document = crate::graphs::load_graph(project, id)?;
    if document.kind != engine_ai::state_tree::KIND {
        return Err(Error::new(
            "state_tree.graph.kind",
            format!(
                "graph asset {id} is a {} graph, not a state_tree",
                document.kind
            ),
        ));
    }
    engine_ai::state_tree::compile(&document)
        .map(Arc::new)
        .map_err(|d| crate::graphs::into_error(d, &project.assets[id].path))
}

/// Scene-level checks: graph assets exist and compile as state trees, blackboard
/// overrides fit the graph's variables, host inputs exist, and a `move_to` tree
/// can reach a navigation agent.
///
/// # Errors
/// Returns an error when an agent is invalid or its graph or blackboard does not match.
pub fn validate_scene(project: &Project, scene: &Scene) -> Result<()> {
    for entity in &scene.entities {
        let Some(value) = entity.components.custom.get(STATE_TREE_AGENT) else {
            continue;
        };
        let agent: StateTreeAgent = serde_json::from_value(value.data.clone())?;
        agent.check_shape()?;
        project.require_asset(&agent.graph, "graph")?;
        if let Some(navmesh) = &agent.navmesh {
            project.require_asset(navmesh, "navigation")?;
        }
        let tree = compile_graph(project, &agent.graph)?;
        let mut board = Blackboard::from_variables(tree.variables())
            .map_err(|e| Error::new("state_tree.blackboard.invalid", e.to_string()))?;
        for (key, value) in &agent.blackboard {
            board.set_json(key, value).map_err(|e| {
                Error::new(
                    "state_tree.blackboard.invalid",
                    format!("entity {}: {e}", entity.id),
                )
            })?;
        }
        if let Some(input) = tree
            .input_names()
            .iter()
            .find(|i| !INPUTS.contains(&i.as_str()))
        {
            return Err(Error::new(
                "state_tree.input.unknown",
                format!(
                    "graph {} reads host input {input:?}; the runtime provides {}",
                    agent.graph,
                    INPUTS.join(", ")
                ),
            ));
        }
        if tree.uses_move_to() {
            let navigation = entity
                .components
                .custom
                .get(NAVIGATION_AGENT)
                .ok_or_else(|| {
                    Error::new(
                        "state_tree.navigation.missing",
                        format!(
                            "entity {}: graph {} uses move_to, which needs an engine.NavigationAgent",
                            entity.id, agent.graph
                        ),
                    )
                })?;
            let has_navmesh = agent.navmesh.is_some()
                || navigation
                    .data
                    .get("navmesh")
                    .is_some_and(|v| v.is_string());
            if !has_navmesh {
                return Err(Error::new(
                    "state_tree.navigation.missing",
                    format!(
                        "entity {}: move_to needs a navmesh on the agent or on its engine.NavigationAgent",
                        entity.id
                    ),
                ));
            }
        }
    }
    Ok(())
}
