//! Native engine foundation. Project code shares these Rust types in one executable.
//!
//! The ECS layer lives in `engine-ecs` and is re-exported here, so
//! `engine_core::bevy_ecs`, `engine_core::Current` and friends keep resolving.
//! This crate owns app lifecycle, stages, simulation time and run control, and
//! emits `tracing` events for lifecycle transitions (it never installs a
//! subscriber; see `engine-log`).
//!
//! [`EngineApp`] is the entry point; its documentation has a runnable example.
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod app;
mod error;
mod profile;

// Expand bridge: `std-errors-contract` deletes the re-export and the default alias.
pub use anyhow;

/// The engine result alias. By default it is `anyhow::Result`; the
/// `engine_typed_result` rustc cfg (`RUSTFLAGS="--cfg engine_typed_result"`) switches
/// it to `Result<T, engine_core::Error>` ahead of the v0.2.0 contract step. It is a
/// cfg rather than a Cargo feature so `--all-features` cannot flip the alias for
/// unmigrated crates. Code that returns it compiles under both aliases when it uses
/// only `?`, [`Context`] and [`Error::msg`].
#[cfg(not(engine_typed_result))]
pub type Result<T, E = anyhow::Error> = std::result::Result<T, E>;

/// The engine result alias, switched to the typed engine error by `engine_typed_result`.
#[cfg(engine_typed_result)]
pub type Result<T, E = Error> = std::result::Result<T, E>;

pub use engine_ecs::{
    self, Buffered, Current, ExtractedFrom, ExtractionSet, Next, RenderWorld, bevy_ecs,
    cleanup_extracted_entities, extract_component, glam, publish_buffered,
};
pub use error::{Chain, Context, Error, ErrorKind, IntoStdError, StdErrorAdapter};

pub use app::{AppState, EngineApp, RenderFrame, RuntimeControl, Stage, Time};
pub use profile::{FrameProfile, MAX_PROFILE_CAPACITY, ProfileSnapshot, StageProfile, StageTiming};

/// The types most engine code needs, plus the `engine-ecs` (bevy) prelude:
/// `use engine_core::prelude::*;`.
pub mod prelude {
    pub use crate::{AppState, EngineApp, Error, RenderFrame, Result, RuntimeControl, Stage, Time};
    // Shadows the bevy prelude's `ContextExt` (for `BevyError`), whose `context` and
    // `with_context` would otherwise be ambiguous with ours. Only this alias is
    // exported (not `Context` itself), so a module that also imports
    // `bevy_ecs::error::ContextExt` explicitly replaces ours cleanly and gets bevy's
    // methods. Name the trait as `engine_core::Context`.
    pub use crate::Context as ContextExt;
    pub use engine_ecs::prelude::*;
}
