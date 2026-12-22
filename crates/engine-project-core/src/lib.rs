//! The core of an authored project: schema and catalog, content loading, persistence, input,
//! events, the authored components and validators of every area, and the runtime kernel.
//!
//! It is the lowest of the `engine-project-*` crates and knows neither the `Runtime` nor any
//! area service. `engine-project` builds on it and re-exports everything public here at the
//! same paths; depend on that crate, not on this one. Items marked `#[doc(hidden)]` are shared
//! with the other project crates only. See `docs/decisions/engine-project-split.md`.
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
pub mod acoustics;
pub mod ai;
pub mod captions;
pub mod catalog;
pub mod content;
pub mod content_roots;
mod error;
pub mod events;
pub mod gameplay;
pub mod gameplay2d;
pub mod graphs;
pub mod indirect;
pub mod input;
pub mod lighting2d;
pub mod lights;
pub mod localization;
pub mod model_import;
pub mod networking;
pub mod particles;
pub mod persistence;
pub mod post;
pub mod raytracing;
pub mod rendering3d;
pub mod runtime;
pub mod scheduled_events;
pub mod schema;
pub mod scripting;
pub mod sequencer;
pub mod services;
pub mod simulation;
pub mod threading;
pub mod transforms;
pub mod ui;
pub mod ui_tree;
pub mod video;
#[doc(hidden)]
pub mod walk;
pub mod world;
pub mod world_text;
pub mod xr;

pub use catalog::{ComponentCatalog, ComponentDescriptor, CustomValue, register_component};
pub use content::GeometryOverride;
pub use error::{Diagnostic, Error, Result};
pub use events::{
    EngineEvent, EventBinding, EventBindings, EventLimits, emit_event, emit_events,
    register_event_handler,
};
pub use input::{ActionFrame, ActionMapper, InputSnapshot, RawInput};
pub use runtime::{
    AuthoredId, NativeScript, RenderFrame, ScriptFactory, ScriptRegistry, register_script,
};
pub use scheduled_events::{EventSchedule, EventTrace, ScheduledEvent};
pub use schema::*;
pub use transforms::{Parent, WorldTransform, refresh_world_transforms, world_transform};
