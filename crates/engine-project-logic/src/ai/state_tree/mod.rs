//! AI gameplay for the runtime: state tree agents.
//!
//! * `engine.StateTreeAgent` ([`StateTreeAgent`]): runs a `state_tree` graph asset
//!   on an entity.
//! * [`register_state_tree_task`] and [`register_state_tree_evaluator`]: native
//!   tasks and evaluators the graph names.
//! * `state_tree.state_entered` / `state_tree.state_exited` / `state_tree.finished`
//!   events and the `state_trees` telemetry of the runtime snapshot.
//!
//! The service ticks right after the behavior trees and immediately before
//! `simulation::step`, so a `move_to` task that sets the entity's
//! `engine.NavigationAgent` target is routed in the same tick. Events targeted at
//! the entity (including `navigation.*`) are delivered to the tree as the events
//! `on_event` transitions listen for. See `docs/ai-state-trees.md`.
use crate::{Error, Result};
use bevy_ecs::prelude::*;
use engine_ai::behavior_tree::TaskFactory;
use engine_core::EngineApp;
use engine_project_core::ai::state_tree::component;

mod host;
mod runtime;

pub use engine_project_core::ai::state_tree::{
    INPUTS, MAX_OVERRIDES, STATE_TREE_AGENT, StateTreeAgent, descriptor, validate_scene,
};
pub use runtime::{
    AgentStatus, EVENT_FINISHED, EVENT_STATE_ENTERED, EVENT_STATE_EXITED, MAX_AGENTS,
    MAX_EVENTS_PER_TICK, MAX_STATE_EVENTS_PER_AGENT, STATUS_MAX_AGENTS, STATUS_MAX_TRANSITIONS,
    StateTreeStatus, StateTrees, prepare, shutdown, status, step,
};

/// Registers the component adapter and the runtime service.
///
/// # Errors
/// `component.schema.invalid` when the component adapter cannot be registered (no
/// project, undeclared component, version mismatch or already registered).
pub fn register(app: &mut EngineApp) -> Result<()> {
    crate::register_component::<StateTreeAgent>(app, STATE_TREE_AGENT, 1)?;
    app.world_mut().insert_resource(StateTrees::default());
    Ok(())
}

fn trees<'a>(app: &'a mut EngineApp, what: &str) -> Result<Mut<'a, StateTrees>> {
    app.world_mut()
        .get_resource_mut::<StateTrees>()
        .ok_or_else(|| {
            Error::new(
                "state_tree.unavailable",
                format!("{what} needs a project runtime"),
            )
        })
}

/// Registers an engine-provided task under a reserved name (user registrations of the
/// same name are then refused as duplicates).
pub(super) fn register_builtin(
    app: &mut EngineApp,
    name: &str,
    factory: TaskFactory<World>,
) -> Result<()> {
    register_state_tree_task(app, name, factory)
}

/// Registers a native task under `name` for `native_task` nodes. Register before
/// the runtime starts; the factory runs once per agent and graph node and its
/// result is reused across activations. `start` runs when the owning state is
/// entered, `tick` on every later tree tick, `abort` when the state is exited
/// while the task still runs.
///
/// # Errors
/// `state_tree.unavailable` for an `app` that is not a project runtime, and
/// `state_tree.native.duplicate` for a repeated name or one that is not 1-128
/// characters long.
pub fn register_state_tree_task(
    app: &mut EngineApp,
    name: &str,
    factory: TaskFactory<World>,
) -> Result<()> {
    trees(app, "register_state_tree_task")?
        .tasks
        .register(name, factory)
        .map_err(|message| Error::new("state_tree.native.duplicate", message))
}

/// Registers a native evaluator under `name` for `native_evaluator` nodes. Its
/// `start` runs on the tree's first tick (in place of a tick), `tick` on every
/// later tick before transitions are evaluated, and `abort` when the tree ends.
/// The returned status is ignored. Names are separate from task names.
///
/// # Errors
/// `state_tree.unavailable` for an `app` that is not a project runtime, and
/// `state_tree.native.duplicate` for a repeated name or one that is not 1-128
/// characters long.
pub fn register_state_tree_evaluator(
    app: &mut EngineApp,
    name: &str,
    factory: TaskFactory<World>,
) -> Result<()> {
    trees(app, "register_state_tree_evaluator")?
        .evaluators
        .register(name, factory)
        .map_err(|message| Error::new("state_tree.native.duplicate", message))
}
