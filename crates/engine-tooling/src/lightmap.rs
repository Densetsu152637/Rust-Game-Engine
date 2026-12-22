//! Lightmap baking for projects: reads a scene into the input of `engine-lightmap`, and
//! publishes the result as the lightmaps of an `indirect` asset.
//!
//! [`run()`] does the whole job, and [`inspect()`] finds the state without writing anything. The
//! steps are public for tools that need one of them: [`lock`], [`preflight`], [`collect()`],
//! [`state()`], [`publish()`] and [`clear()`]. [`unwrap_uv2`] copies a mesh into a new asset with a
//! generated second UV set.
//!
//! Guide for game authors: `docs/rendering-lightmaps.md`. Design:
//! `docs/decisions/lightmap-baker.md`.
//!
//! The module needs the default feature `lightmap`. Generated games build this crate without it.

mod atmosphere;
mod clear;
mod collect;
mod error;
mod publish;
pub(crate) mod report;
mod run;
mod state;
mod types;
mod unwrap;

pub use clear::clear;
pub use collect::collect;
pub use error::LightmapToolError;
pub use publish::{BakeLock, lock, publish};
pub(crate) use run::clear_scene;
pub use run::{Inspection, inspect, run};
pub use state::{preflight, state};
pub use types::{
    BakeRecord, BakeState, BakeTarget, CollectRequest, CollectedScene, FaultKind, PayloadRecord,
    PendingRecord, PriorState, PublishOptions, PublishReport, PublishStep, Result, RunReport,
    RunRequest, SourceFile, ToolWarning,
};
pub use unwrap::{UnwrapReport, unwrap_uv2};
