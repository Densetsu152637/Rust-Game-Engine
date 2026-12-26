//! Render features that draw the physics module's output through the render extension API
//! (`engine-render-pipeline`): the debug view as lines, cloth and soft-body surfaces, particle
//! fluids as sphere impostors and destruction fragments. See `docs/physics-rendering.md`.
//!
//! A host must call BOTH `install_physics_extraction` and `register_physics_features`:
//! installing the extraction also marks the fragment renderer, which is what makes scene
//! extraction hide the intact mesh of a fractured entity. Without them the intact mesh stays
//! visible and nothing draws the fragments.
//!
//! ```
//! # use engine_physics_render::*;
//! # fn main() -> engine_core::Result<()> {
//! // Game setup, before the runner starts:
//! let mut app = engine_core::EngineApp::new();
//! install_physics_extraction(&mut app, PhysicsRenderConfig::default())?;
//! let mut features = engine_render_pipeline::PipelineFeatures::default();
//! let status = register_physics_features(&mut features)?;
//! app.world_mut().insert_resource(features);
//! # Ok(())
//! # }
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

mod buffers;
pub mod caustics;
mod config;
mod error;
mod extract;
mod fluid;
mod fluid_surface;
mod gpu;
mod lines;
mod status;
mod surface;

pub use buffers::{GrowBuffer, MIN_BUFFER_BYTES, grown_capacity};
pub use config::{
    FluidColorMode, FluidStyle, MAX_DEBUG_SEGMENTS, MAX_FLUID_PARTICLES, MAX_FRAGMENTS,
    MAX_SURFACE_VERTICES, PhysicsRenderConfig, PhysicsRenderToggles, SurfaceShading,
};
pub use error::{Error, Result};
pub use extract::{
    DebugState, ExtractRevisions, FragmentDraw, PhysicsRenderExtract, build_extract,
    extract_physics_render, install_physics_extraction, transform_matrix,
};
pub use fluid::{FluidFeature, ParticleBatch, ParticleInstance, build_particles, particle_color};
pub use fluid_surface::{FluidSurface, FluidSurfaceSink};
pub use lines::{DebugLinesFeature, LineBatch, LineInstance, build_lines};
pub use status::{
    FeatureActivity, FeatureStatus, PhysicsRenderStatus, PhysicsRenderStatusHandle, ShadingReport,
};
pub use surface::{
    IndexedObject, SurfaceBatch, SurfaceFeature, SurfaceKind, build_fragments, build_indexed,
};

use engine_render_pipeline::PipelineFeatures;

/// Feature names registered by [`register_physics_features`].
pub mod names {
    pub use crate::fluid::NAME as FLUID;
    pub use crate::lines::NAME as DEBUG_LINES;
    pub use crate::surface::{CLOTH, FRAGMENTS, SOFT_BODY};
    /// All five, in registration order.
    pub const ALL: [&str; 5] = [DEBUG_LINES, CLOTH, SOFT_BODY, FRAGMENTS, FLUID];
}

/// Registers the five physics features with the default [`PhysicsRenderConfig`].
///
/// # Errors
///
/// [`Error::Pipeline`] when `features` already holds one of the names.
pub fn register_physics_features(
    features: &mut PipelineFeatures,
) -> Result<PhysicsRenderStatusHandle> {
    register_physics_features_with(features, &PhysicsRenderConfig::default())
}

/// Registers `physics.debug_lines`, `physics.cloth`, `physics.soft_body`, `physics.fragments`
/// and `physics.fluid`. A feature whose flag in `config.enabled` is off is registered disabled
/// by default (cameras can still enable it with `Camera3D.render_features`). Use the same
/// `config` for [`install_physics_extraction`]. The returned handle reports what each feature
/// drew and why it did not.
///
/// # Errors
///
/// [`Error::InvalidConfig`] when `config` is out of range (nothing is registered), and
/// [`Error::Pipeline`] when `features` already holds one of the names.
pub fn register_physics_features_with(
    features: &mut PipelineFeatures,
    config: &PhysicsRenderConfig,
) -> Result<PhysicsRenderStatusHandle> {
    config.validate()?;
    let status = PhysicsRenderStatusHandle::default();
    features.register(DebugLinesFeature::new(config.clone(), status.clone()))?;
    for kind in [
        SurfaceKind::Cloth,
        SurfaceKind::SoftBody,
        SurfaceKind::Fragments,
    ] {
        features.register(SurfaceFeature::new(kind, config.clone(), status.clone()))?;
    }
    features.register(FluidFeature::new(config.clone(), status.clone()))?;
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_adds_five_named_features_and_rejects_a_second_set() {
        let mut features = PipelineFeatures::default();
        register_physics_features(&mut features).unwrap();
        let registered = features.0.names();
        for name in names::ALL {
            assert!(registered.contains(&name), "{name} registered");
        }
        assert!(register_physics_features(&mut features).is_err());
    }

    #[test]
    fn disabled_flags_register_features_disabled_by_default() {
        let mut features = PipelineFeatures::default();
        let mut config = PhysicsRenderConfig::default();
        config.enabled.fluid = false;
        config.enabled.debug_lines = false;
        register_physics_features_with(&mut features, &config).unwrap();
        let descriptors: Vec<_> = features
            .0
            .descriptors()
            .filter(|d| d.name.starts_with("physics."))
            .map(|d| (d.name.clone(), d.enabled_by_default))
            .collect();
        assert_eq!(descriptors.len(), 5);
        for (name, enabled) in descriptors {
            assert_eq!(
                enabled,
                name != names::FLUID && name != names::DEBUG_LINES,
                "{name}"
            );
        }
    }

    #[test]
    fn invalid_config_is_rejected_before_registering() {
        let mut features = PipelineFeatures::default();
        let config = PhysicsRenderConfig {
            max_fragments: 0,
            ..PhysicsRenderConfig::default()
        };
        assert!(register_physics_features_with(&mut features, &config).is_err());
        assert!(!features.0.names().contains(&names::CLOTH));
    }
}
