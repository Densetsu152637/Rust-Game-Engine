//! The runtime half of the authored simulation: physics and its features, animation, mesh
//! deformation, navigation and crowds.
//!
//! It depends on `engine-project-core` and `engine-project-net` among the `engine-project-*`
//! crates and re-exports the authored half of `simulation` from the core by name.
//! `engine-project` re-exports every public item of `simulation` at the same path and adds the
//! functions that build a `Runtime`; depend on that crate, not on this one. Items marked
//! `#[doc(hidden)]` are shared with it only. See `docs/decisions/engine-project-split.md`.
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod simulation;

// Core and networking names the module above reaches through `crate::`.
use engine_project_core::{
    ActionFrame, AuthoredId, Collider2D, EngineEvent, Error, EventLimits, GeometryOverride, Parent,
    Project, Result, Transform, content, emit_event, graphs, model_import, register_component,
    runtime, schema, services, transforms, walk, world_transform,
};
use engine_project_net::networking;
