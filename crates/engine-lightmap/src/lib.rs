//! Offline CPU lightmap baker for static meshes.
//!
//! [`plan`] checks the second UV sets of a [`BakeInput`] and packs one region per receiver;
//! [`bake()`] path-traces the indirect light of every covered texel. The result holds incident
//! diffuse radiance (irradiance / pi) with the camera exposure applied, which is the unit of the
//! engine's `indirect` asset. `engine-tooling` builds the input from a project and publishes the
//! result. This crate has no project-format, ECS, device or window dependency.
//!
//! A stage whose roadmap node has not landed returns [`LightmapError::Unsupported`] and says so
//! in its own documentation. Design: `docs/decisions/lightmap-baker.md`.
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod atlas;
mod bake;
mod error;
mod output;
mod settings;
mod types;

// Stages between `plan` and the result. Public only so that the nodes that fill them can land
// one by one without dead code; not part of the supported interface.
#[doc(hidden)]
pub mod denoise;
#[doc(hidden)]
pub mod dilate;
#[doc(hidden)]
pub mod seams;
#[doc(hidden)]
pub mod texels;

pub use atlas::plan;
pub use bake::bake;
pub use error::{LightmapError, Result, Uv2Problem};
pub use output::{
    AtlasPlan, BakeControl, BakeOutput, BakePhase, BakeProgress, BakeStats, BakeWarning,
    LightmapImage, Region,
};
pub use settings::{BakePreset, BakeSettings, SkyMode};
pub use types::{
    BakeInput, BakeInstance, BakeLight, BakeLightShape, BakeMaterial, BakeMesh, BakeReceiver,
    BakeSide, BakeTexture, Sky,
};
