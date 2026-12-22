//! Authored projects, deterministic desktop gameplay, and CPU render extraction.
//! Native game systems register directly on [`engine_core::EngineApp`].
//!
//! The schema, catalog, authored components and runtime kernel are in `engine-project-core`,
//! the game UI in `engine-project-ui`, networking in `engine-project-net`, the simulation
//! services in `engine-project-sim`, world building and sequencing in
//! `engine-project-world` and the game logic (AI, gameplay, scripting) in
//! `engine-project-logic`; all six are re-exported here at their module paths.
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod acoustics;
pub mod audio;
pub mod document;
pub mod host_service;
#[cfg(not(target_arch = "wasm32"))]
pub mod ml;
pub mod runtime;
pub mod simulation;
pub mod video;
pub mod world;
pub mod xr;

use engine_project_core::walk;
pub use engine_project_core::{
    catalog, content, content_roots, events, gameplay2d, graphs, indirect, input, lighting2d,
    lights, model_import, particles, persistence, post, raytracing, rendering3d, scheduled_events,
    schema, services, threading, transforms, ui,
};
pub use engine_project_logic::{ai, gameplay, scripting};
pub use engine_project_net::networking;
pub use engine_project_ui::{accessibility, captions, localization, remap_ui, ui_tree, world_text};
pub use engine_project_world::sequencer;

pub use document::{EditOperation, SceneDocument};
pub use engine_project_core::schema::{
    Asset, COMPONENT_NAMES, Camera2D, Collider2D, ComponentDoc, Components, MeshRenderer, Project,
    RustConfig, SCENE_RULES, Scene, SceneEntity, Script, SpriteRenderer, SteamManifest,
    ThreadingManifest, Transform, component_docs, confined_file, load_scene,
};
pub use engine_project_core::{
    ActionFrame, ActionMapper, AuthoredId, ComponentCatalog, ComponentDescriptor, CustomValue,
    Diagnostic, EngineEvent, Error, EventBinding, EventBindings, EventLimits, EventSchedule,
    EventTrace, GeometryOverride, InputSnapshot, NativeScript, Parent, RawInput, RenderFrame,
    Result, ScheduledEvent, ScriptFactory, ScriptRegistry, WorldTransform, emit_event, emit_events,
    refresh_world_transforms, register_component, register_event_handler, register_script,
    world_transform,
};
pub use host_service::{HostService, HostServiceExit};
pub use runtime::{Runtime, RuntimeSnapshot};
