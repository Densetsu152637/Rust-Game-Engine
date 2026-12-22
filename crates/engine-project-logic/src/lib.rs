//! The runtime half of the authored game logic: AI (behavior trees, state trees, perception,
//! environment queries, smart objects), gameplay abilities and progression, and the script hosts.
//!
//! It depends on `engine-project-core` and `engine-project-sim` among the `engine-project-*`
//! crates and re-exports the authored halves of its modules from the core by name.
//! `engine-project` re-exports everything public here at the same paths; depend on that crate,
//! not on this one. See `docs/decisions/engine-project-split.md`.
pub mod ai;
pub mod gameplay;
pub mod scripting;

// Core and simulation names the modules above reach through `crate::`.
use engine_project_core::{
    EngineEvent, Error, Project, Result, Transform, catalog, emit_events, events,
    register_component, register_event_handler, runtime, services, walk, world_transform,
};
use engine_project_sim::simulation;
