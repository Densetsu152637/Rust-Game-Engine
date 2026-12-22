//! The runtime half of world building (terrain, foliage, water, level streaming, procedural
//! content, large-world coordinates, tilemaps) and of the cinematic sequencer.
//!
//! It depends on `engine-project-core`, `engine-project-net` and `engine-project-sim` among the
//! `engine-project-*` crates and re-exports the authored halves of its modules from the core by
//! name. `engine-project` re-exports `sequencer`, and every public item of `world` at the same
//! path, and adds the function that builds a `Runtime`; depend on that crate, not on this one.
//! Items marked `#[doc(hidden)]` are shared with it only. See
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

pub mod sequencer;
pub mod world;

// Core, networking and simulation names the modules above reach through `crate::`.
use engine_project_core::{
    Collider2D, Components, EngineEvent, Error, GeometryOverride, MeshRenderer, Parent, Project,
    Result, Scene, SceneEntity, Transform, catalog, confined_file, content, emit_events,
    load_scene, refresh_world_transforms, register_component, rendering3d, runtime, schema,
    services, transforms, walk, world_transform,
};
use engine_project_net::networking;
use engine_project_sim::simulation;
