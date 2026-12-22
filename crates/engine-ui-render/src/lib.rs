//! GPU render features for the game UI, as `engine-render-pipeline` features.
//!
//! * `ui.sdf_text` (Overlay): screen-space UI text of SDF font families, drawn
//!   from engine-text SDF atlas pages ([`SdfTextFeature`]).
//! * `ui.world` (Transparent): `engine.UiWorldPanel` and `engine.WorldText` in
//!   `Camera3D` scenes, depth-tested, sorted back to front and billboarded per
//!   view ([`WorldUiFeature`]).
//! * `ui.color_filter` (Composite): the colour-vision filter driven by
//!   `engine.AccessibilitySettings` ([`ColorFilterFeature`], matrices in
//!   [`color`]).
//!
//! The features read what `engine-project`'s draw extraction publishes into
//! the shared [`UiGpuQueue`] and report their state back through it
//! (`RuntimeSnapshot.ui_render`, `TextRenderStatus`). Desktop window and
//! screenshot hosts install defaults. Standalone renderers can opt in:
//!
//! ```
//! # fn main() -> engine_core::Result<()> {
//! let mut app = engine_core::EngineApp::new();
//! engine_ui_render::install(&mut app)?;
//! # Ok(())
//! # }
//! ```
//!
//! or, when the game builds its own `PipelineFeatures` resource,
//! `engine_ui_render::register(&mut features, &queue)`. Content is routed to a
//! feature only while it is prepared on a renderer; otherwise it keeps its 2D
//! path and the status says why (see `docs/ui-render.md`).
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod color;
mod error;
mod filter;
pub mod gpu;
pub mod layout;
mod sdf_text;
mod world;

pub use engine_project::ui_tree::{
    FEATURE_COLOR_FILTER, FEATURE_SDF_TEXT, FEATURE_WORLD, UiFeatureState, UiFeatureStatus,
    UiGpuFeature, UiGpuQueue, UiRenderStatus,
};
pub use error::{Error, Result};
pub use filter::ColorFilterFeature;
pub use sdf_text::SdfTextFeature;
pub use world::WorldUiFeature;

use engine_core::{EngineApp, bevy_ecs};
use engine_render_pipeline::PipelineFeatures;

/// Which UI features [`register_with`] adds. The default adds all three.
///
/// Screen SDF and final filtering support late presentation on generated
/// frames. A host can install defaults while explicit options preserve opt-out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, bevy_ecs::prelude::Resource)]
pub struct UiRenderOptions {
    /// Add `ui.sdf_text`.
    pub sdf_text: bool,
    /// Add `ui.world`.
    pub world_ui: bool,
    /// Add `ui.color_filter`.
    pub color_filter: bool,
}

impl Default for UiRenderOptions {
    fn default() -> Self {
        Self {
            sdf_text: true,
            world_ui: true,
            color_filter: true,
        }
    }
}

/// Register the three UI features into `features`, sharing `queue` (the
/// runtime's `UiGpuQueue` resource). Registering a name twice (for example
/// calling this twice) is an error.
///
/// # Errors
///
/// [`Error::Pipeline`] when `features` already holds one of the names.
pub fn register(features: &mut PipelineFeatures, queue: &UiGpuQueue) -> Result<()> {
    register_with(features, queue, UiRenderOptions::default())
}

/// [`register`] with a choice of features.
///
/// # Errors
///
/// [`Error::Pipeline`] when `features` already holds one of the chosen names.
pub fn register_with(
    features: &mut PipelineFeatures,
    queue: &UiGpuQueue,
    options: UiRenderOptions,
) -> Result<()> {
    if options.world_ui {
        features.register(WorldUiFeature::new(queue.clone()))?;
    }
    if options.color_filter {
        features.register(ColorFilterFeature::new(queue.clone()))?;
    }
    if options.sdf_text {
        features.register(SdfTextFeature::new(queue.clone()))?;
    }
    Ok(())
}

/// Register the UI features into the app's `PipelineFeatures` resource (created
/// when absent), using the runtime's `UiGpuQueue`. Call once before the
/// runner starts.
///
/// # Errors
///
/// [`Error::Pipeline`] when the app's features already hold one of the names.
pub fn install(app: &mut EngineApp) -> Result<()> {
    install_with(app, UiRenderOptions::default())
}

/// [`install`] with a choice of features.
///
/// # Errors
///
/// [`Error::Pipeline`] when the app's features already hold one of the chosen names.
pub fn install_with(app: &mut EngineApp, options: UiRenderOptions) -> Result<()> {
    let world = app.world_mut();
    world.insert_resource(options);
    let queue = match world.get_resource::<UiGpuQueue>() {
        Some(queue) => queue.clone(),
        None => {
            let queue = UiGpuQueue::default();
            world.insert_resource(queue.clone());
            queue
        }
    };
    let mut features = world
        .remove_resource::<PipelineFeatures>()
        .unwrap_or_default();
    let result = register_with(&mut features, &queue, options);
    world.insert_resource(features);
    result
}

/// Install defaults for GPU hosts while respecting explicit installation,
/// explicit all-false options, and features already supplied by game code.
///
/// # Errors
///
/// [`Error::Pipeline`] when a feature cannot be registered.
pub fn install_defaults(app: &mut EngineApp) -> Result<()> {
    let world = app.world();
    if world.contains_resource::<UiRenderOptions>()
        || world
            .get_resource::<UiGpuQueue>()
            .is_some_and(UiGpuQueue::any_registered)
    {
        return Ok(());
    }
    let registry = world.get_resource::<PipelineFeatures>();
    let missing = |name| registry.is_none_or(|features| features.0.descriptor(name).is_none());
    let options = UiRenderOptions {
        sdf_text: missing(FEATURE_SDF_TEXT),
        world_ui: missing(FEATURE_WORLD),
        color_filter: missing(FEATURE_COLOR_FILTER),
    };
    install_with(app, options)
}

#[cfg(test)]
mod default_tests {
    use super::*;
    #[test]
    fn gpu_defaults_are_idempotent_and_explicit_empty_options_win() {
        let mut app = EngineApp::new();
        install_defaults(&mut app).unwrap();
        install_defaults(&mut app).unwrap();
        assert_eq!(app.world().resource::<PipelineFeatures>().0.len(), 3);
        let mut opted_out = EngineApp::new();
        install_with(
            &mut opted_out,
            UiRenderOptions {
                sdf_text: false,
                world_ui: false,
                color_filter: false,
            },
        )
        .unwrap();
        install_defaults(&mut opted_out).unwrap();
        assert!(
            opted_out
                .world()
                .resource::<PipelineFeatures>()
                .0
                .is_empty()
        );
    }
    #[test]
    fn explicitly_registered_subset_is_not_replaced_by_defaults() {
        let mut app = EngineApp::new();
        install_with(
            &mut app,
            UiRenderOptions {
                sdf_text: true,
                world_ui: false,
                color_filter: false,
            },
        )
        .unwrap();
        install_defaults(&mut app).unwrap();
        assert_eq!(
            app.world().resource::<PipelineFeatures>().0.names(),
            [FEATURE_SDF_TEXT]
        );
    }
}
