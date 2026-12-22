//! The runtime half of authored networking: sessions over an `engine-network` endpoint,
//! snapshot and delta replication, remote calls, lag compensation and voice.
//!
//! It depends on `engine-project-core` alone among the `engine-project-*` crates and
//! re-exports the authored half of `networking` from there by name. A session attaches to any
//! `RuntimeHost`, which `Runtime` in `engine-project` implements. `engine-project` re-exports
//! `networking` at the same path; depend on that crate, not on this one. See
//! `docs/decisions/engine-project-split.md`.
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod networking;

// Core names the module above reaches through `crate::`.
use engine_project_core::{
    EngineEvent, Error, Parent, Result, Scene, SceneEntity, Script, Transform, catalog, emit_event,
    refresh_world_transforms, register_component, runtime, services, transforms, walk,
    world_transform,
};
