//! Bounded HDR depth of field, motion blur, spatial AA and the native temporal
//! resolve (see [`temporal`]).
//!
//! Register [`DepthOfFieldFeature`] and [`MotionBlurFeature`] on a
//! [`engine_render_pipeline::ScenePipeline`], then enable their names through
//! per-view feature overrides and set per-view parameters with [`PostEffects`].
//!
//! ```
//! use engine_render_pipeline::ViewId;
//! use engine_render_post_effects::{
//!     DepthOfFieldFeature, DepthOfFieldSettings, MotionBlurFeature, PostEffects,
//! };
//!
//! let controls = PostEffects::default();
//! // Register both on the scene pipeline; they share the controls.
//! let _features = (
//!     DepthOfFieldFeature::new(controls.clone()),
//!     MotionBlurFeature::new(controls.clone()),
//! );
//! controls.set_dof(ViewId(0), Some(DepthOfFieldSettings::default()))?;
//! controls.set_motion_blur(ViewId(0), None)?;
//! # Ok::<(), engine_render_post_effects::PostEffectsError>(())
//! ```

#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod error;
mod features;
mod settings;
pub mod temporal;

pub use error::PostEffectsError;
pub use features::{DepthOfFieldFeature, MotionBlurFeature, SpatialAaFeature};
pub use settings::{DepthOfFieldSettings, MotionBlurSettings, PostEffects, SpatialAaSettings};
pub use temporal::{
    MAX_HISTORY_FRAMES, TEMPORAL_RESOLVE_FEATURE, TemporalControls, TemporalResolveFeature,
    TemporalResolveSettings, TemporalStatus,
};

/// Registered name of [`DepthOfFieldFeature`].
pub const DOF_FEATURE: &str = "effects.dof";
/// Registered name of [`MotionBlurFeature`].
pub const MOTION_BLUR_FEATURE: &str = "effects.motion_blur";
/// Registered name of [`SpatialAaFeature`].
pub const SPATIAL_AA_FEATURE: &str = "effects.spatial_aa";
/// Largest blur radius, in output pixels, of depth of field and motion blur.
pub const MAX_BLUR_RADIUS_PIXELS: f32 = 24.0;
/// Largest [`MotionBlurSettings::shutter_scale`].
pub const MAX_SHUTTER_SCALE: f32 = 2.0;
