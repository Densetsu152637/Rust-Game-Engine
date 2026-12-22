//! AI gameplay for the runtime: behavior tree and state tree agents, perception.
//!
//! * `engine.BehaviorTreeAgent` ([`BehaviorTreeAgent`]): runs a `behavior_tree`
//!   graph asset on an entity.
//! * [`register_bt_task`]: native tasks and services the graph names.
//! * `behavior_tree.finished` / `behavior_tree.aborted` events and the
//!   `behavior_trees` telemetry of the runtime snapshot.
//! * [`state_tree`]: `engine.StateTreeAgent`, its native API, events and the
//!   `state_trees` telemetry.
//! * [`perception`]: sight, hearing and damage senses, memory, events, blackboard
//!   keys and the `perception` telemetry.
//! * [`env_query`] and [`smart_object`]: environment queries, smart object slots and
//!   the built-in `engine.run_query` / `engine.use_smart_object` tree tasks.
//!
//! * [`crate::gameplay`]: the ability system service and the built-in
//!   `engine.activate_ability` / `engine.wait_ability_end` tree tasks.
//!
//! The services run immediately before `simulation::step` (perception, smart
//! objects, queries and abilities first, then behavior trees, then state trees),
//! so a `move_to` task that sets the entity's `engine.NavigationAgent` target is
//! routed in the same tick. See `docs/ai-behavior-trees.md` and
//! `docs/ai-state-trees.md`.
use crate::{Error, Result};
use bevy_ecs::prelude::*;
use engine_ai::behavior_tree::TaskFactory;
use engine_core::EngineApp;
use engine_project_core::ai::component;

pub mod env_query;
mod host;
pub mod perception;
mod runtime;
pub mod smart_object;
pub mod state_tree;
mod tasks;

pub use engine_project_core::ai::{
    BEHAVIOR_TREE_AGENT, BehaviorTreeAgent, MAX_OVERRIDES, descriptor, descriptors,
    validate_behavior_trees, validate_scene,
};
// Native tasks implement `NativeTask<World>`: `cx.world` is the live world and
// `cx.subject` the agent entity's bits (`Entity::from_bits`).
pub use engine_ai::{
    BbValue, Blackboard as BtBlackboard,
    behavior_tree::{NativeTask, Status as TaskStatus, TaskContext},
};
pub use env_query::{ENVIRONMENT_QUERIES, EnvironmentQueries, status as env_query_status};
pub use perception::{
    PERCEPTION_NOISE, PERCEPTION_SENSOR, PERCEPTION_SETTINGS, PERCEPTION_STIMULUS, PerceptionNoise,
    PerceptionSensor, PerceptionSettings, PerceptionStatus, PerceptionStimulus, Perceptions,
    register_hearing_attenuation, report_damage, report_noise, status as perception_status,
};
pub use runtime::{
    AgentStatus, BehaviorTreeStatus, BehaviorTrees, EVENT_ABORTED, EVENT_FINISHED, MAX_AGENTS,
    MAX_EVENTS_PER_TICK, STATUS_MAX_AGENTS, status,
};
pub use smart_object::{SMART_OBJECT, SmartObject, status as smart_object_status};
pub use state_tree::{
    STATE_TREE_AGENT, StateTreeAgent, StateTreeStatus, StateTrees, register_state_tree_evaluator,
    register_state_tree_task, status as state_tree_status,
};

/// Registers the component adapters and the runtime services.
///
/// # Errors
/// `component.schema.invalid` when a component adapter cannot be registered (no project,
/// undeclared component, version mismatch or already registered),
/// `event.handler.invalid`/`event.handler.duplicate` for the ability trigger handler, and
/// `behavior_tree.native.duplicate` or `state_tree.native.duplicate` when a built-in task
/// name is taken.
pub fn register(app: &mut EngineApp) -> Result<()> {
    crate::register_component::<BehaviorTreeAgent>(app, BEHAVIOR_TREE_AGENT, 1)?;
    app.world_mut().insert_resource(BehaviorTrees::default());
    state_tree::register(app)?;
    perception::register(app)?;
    smart_object::register(app)?;
    env_query::register(app)?;
    crate::gameplay::register(app)?;
    // Built-in tree tasks under reserved names.
    for (name, factory) in [
        (
            tasks::RUN_QUERY,
            tasks::run_query_factory as TaskFactory<World>,
        ),
        (tasks::USE_SMART_OBJECT, tasks::use_smart_object_factory),
        (
            crate::gameplay::tasks::ACTIVATE_ABILITY,
            crate::gameplay::tasks::activate_ability_factory,
        ),
        (
            crate::gameplay::tasks::WAIT_ABILITY_END,
            crate::gameplay::tasks::wait_ability_end_factory,
        ),
    ] {
        app.world_mut()
            .resource_mut::<BehaviorTrees>()
            .registry
            .register(name, factory)
            .map_err(|m| Error::new("behavior_tree.native.duplicate", m))?;
        state_tree::register_builtin(app, name, factory)?;
    }
    Ok(())
}

/// Brings every AI service in line with the world's agent components. Called at
/// runtime start and after scene transitions.
///
/// # Errors
/// The errors of [`perception::prepare`], `smart_object::prepare`,
/// [`gameplay::prepare`](crate::gameplay::prepare), the behavior tree service
/// (`behavior_tree.capacity`, an invalid component or graph asset,
/// `behavior_tree.native.unregistered`, `behavior_tree.blackboard.invalid`,
/// `behavior_tree.native.failed` or a rejected event) and [`state_tree::prepare`], in that
/// order; the first one stops the rest.
///
/// # Panics
/// If an enabled agent's graph has to be compiled in a world without a
/// `ProjectResource`; a project runtime always has one.
pub fn prepare(world: &mut World) -> Result<()> {
    perception::prepare(world)?;
    smart_object::prepare(world)?;
    crate::gameplay::prepare(world)?;
    runtime::prepare(world)?;
    state_tree::prepare(world)
}

/// Ticks every due agent: behavior trees, then state trees. Runs once per runtime
/// tick, before `simulation::step`.
///
/// # Errors
/// The errors of [`perception::step`], [`smart_object::step`],
/// [`gameplay::step`](crate::gameplay::step), the behavior tree service (as in
/// [`prepare`]) and [`state_tree::step`], in that order; the first one stops the rest.
///
/// # Panics
/// If an enabled agent's graph has to be compiled in a world without a
/// `ProjectResource`; a project runtime always has one.
pub fn step(world: &mut World, dt: f32) -> Result<()> {
    perception::step(world, dt)?;
    smart_object::step(world, dt)?;
    env_query::step(world)?;
    crate::gameplay::step(world, dt)?;
    runtime::step(world, dt)?;
    state_tree::step(world, dt)
}

/// Stops every running tree without emitting events. Called when the runtime
/// stops.
pub fn shutdown(world: &mut World) {
    runtime::shutdown(world);
    state_tree::shutdown(world);
    crate::gameplay::shutdown(world);
}

/// Registers a native task or service under `name` for `native_task`,
/// `native_service` nodes. Register before the runtime starts; the factory runs
/// once per agent and graph node and its result is reused across activations.
///
/// # Errors
/// `behavior_tree.unavailable` for an `app` that is not a project runtime, and
/// `behavior_tree.native.duplicate` for a repeated name or one that is not 1-128
/// characters long.
pub fn register_bt_task(
    app: &mut EngineApp,
    name: &str,
    factory: TaskFactory<World>,
) -> Result<()> {
    let mut trees = app
        .world_mut()
        .get_resource_mut::<BehaviorTrees>()
        .ok_or_else(|| {
            Error::new(
                "behavior_tree.unavailable",
                "register_bt_task needs a project runtime",
            )
        })?;
    trees
        .registry
        .register(name, factory)
        .map_err(|message| Error::new("behavior_tree.native.duplicate", message))
}
