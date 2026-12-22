//! The runtime half of the authored game UI: interaction, styling, data binding, text shaping
//! and extraction of `ui_tree`, plus accessibility, captions, input remapping, localization
//! and world text.
//!
//! It depends on `engine-project-core` alone among the `engine-project-*` crates; each module
//! re-exports its authored half from there by name. `engine-project` re-exports every module
//! here at the same path; depend on that crate, not on this one. Items marked
//! `#[doc(hidden)]` are shared with the other project crates only. See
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

pub mod accessibility;
pub mod captions;
pub mod localization;
pub mod remap_ui;
pub mod ui_tree;
pub mod world_text;

// Core names the modules above reach through `crate::`.
use engine_project_core::{
    ActionFrame, Camera2D, EngineEvent, Error, Project, Result, Transform, content, emit_event,
    input, register_component, rendering3d, runtime, schema, services, ui, walk, world_transform,
};
