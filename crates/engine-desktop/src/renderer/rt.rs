//! The hardware ray-traced lighting tier in the frame (docs/rendering-raytracing.md,
//! "Frame integration").
//!
//! Four Prepass-stage features, `engine.rt.shadows`, `engine.rt.ao`,
//! `engine.rt.reflections` and `engine.rt.gi`, run after the normal and
//! motion prepasses. The first one of a frame reconstructs the RT G-buffer
//! (world positions, `Rgba32Float`, from the prepass depth; normals are the
//! C1 normal target). Each then traces its `engine-render-rt` kernel, denoises
//! the signal with its own [`Denoiser`] (C1 motion vectors, camera cuts from
//! `ViewData.reset_history`) and writes the pipeline's screen-lighting input,
//! which `engine::lighting` applies in the Opaque stage. Without a
//! hardware tier (or on any kernel error) the effect runs its raster
//! fallback instead and reports why: shadows keep the shadow maps, AO runs a
//! screen-space hemisphere SSAO, reflections add nothing and GI keeps the
//! constant ambient.
//!
//! [`RtHost`] owns the shared state: the [`RtDevice`] (created once, when a
//! frame first wants an RT feature, on the renderer's own device), the
//! [`RtScene`] synced incrementally from the frame's meshes, the material
//! table, per-view textures and denoisers, and the per-effect outcome that
//! becomes the [`RayTracingReport`].
//!
//! [`Denoiser`]: engine_render_rt::Denoiser
//! [`RtDevice`]: engine_render_rt::RtDevice
//! [`RtScene`]: engine_render_rt::RtScene
//! [`RayTracingReport`]: engine_project::raytracing::RayTracingReport

mod device;
mod encode;
mod feature;
mod host;
mod passes;
mod report;
mod shared;
mod sync;
#[cfg(test)]
mod tests;
mod trace;

pub use device::{effects_settings, prepare_ray_tracing, request_ray_tracing};
pub(crate) use host::RtHost;

use engine_render_rt::{RtEffect, RtEffectsSettings};

impl super::GpuRenderer {
    /// Opt into per-signal material guides and raw lighting before denoising.
    /// Pass `None` to stop. Raster fallback and views without matching
    /// material guides never notify the observer. The observer runs while
    /// encoding and must not re-enter the renderer or modify its textures.
    pub fn set_reconstruction_observer(
        &mut self,
        observer: Option<engine_render_rt::ReconstructionObserver>,
    ) {
        shared::lock(&self.rt.shared).observer = observer;
    }
}

#[cfg(feature = "dlss")]
impl RtHost {
    pub(super) fn next_serial(&self) -> u64 {
        self.serial + 1
    }

    pub(super) fn reconstruct(&self, observer: Option<engine_render_rt::ReconstructionObserver>) {
        shared::lock(&self.shared).reconstruction = observer;
    }
}

const SHADER: &str = include_str!("rt.wgsl");

/// Feature names of the RT lighting tier (Prepass stage, disabled by
/// default; an enabled `RayTracing` effect turns its feature on).
pub mod rt_names {
    /// Ray-traced shadows.
    pub const SHADOWS: &str = "engine.rt.shadows";
    /// Ray-traced ambient occlusion.
    pub const AO: &str = "engine.rt.ao";
    /// Ray-traced reflections.
    pub const REFLECTIONS: &str = "engine.rt.reflections";
    /// Ray-traced diffuse global illumination.
    pub const GI: &str = "engine.rt.gi";
    /// The four names, in the order above.
    pub const ALL: [&str; 4] = [SHADOWS, AO, REFLECTIONS, GI];
}

/// Instance mask bit of shadow casters (`MeshMaterial.cast_shadows`); every
/// opaque instance also carries bit 1.
const CASTER_MASK: u8 = 0x01;
const VISIBLE_MASK: u8 = 0x02;
/// SSAO samples per pixel of the raster fallback.
const SSAO_SAMPLES: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    Shadows = 0,
    Ao = 1,
    Reflections = 2,
    Gi = 3,
}

impl Effect {
    const ALL: [Effect; 4] = [Effect::Shadows, Effect::Ao, Effect::Reflections, Effect::Gi];

    fn feature(self) -> &'static str {
        rt_names::ALL[self as usize]
    }

    fn rt(self) -> RtEffect {
        match self {
            Effect::Shadows => RtEffect::Shadows,
            Effect::Ao => RtEffect::AmbientOcclusion,
            Effect::Reflections => RtEffect::Reflections,
            Effect::Gi => RtEffect::DiffuseGi,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Effect::Shadows => "shadows",
            Effect::Ao => "ambient_occlusion",
            Effect::Reflections => "reflections",
            Effect::Gi => "diffuse_gi",
        }
    }

    /// What runs when the effect cannot be ray traced.
    fn fallback(self) -> &'static str {
        match self {
            Effect::Shadows => "shadow_maps",
            Effect::Ao => "ssao",
            Effect::Reflections => "none",
            Effect::Gi => "constant_ambient",
        }
    }

    fn enabled(self, settings: &RtEffectsSettings) -> bool {
        match self {
            Effect::Shadows => settings.shadows.enabled,
            Effect::Ao => settings.ambient_occlusion.enabled,
            Effect::Reflections => settings.reflections.enabled,
            Effect::Gi => settings.diffuse_gi.enabled,
        }
    }

    fn set_enabled(self, settings: &mut RtEffectsSettings, on: bool) {
        match self {
            Effect::Shadows => settings.shadows.enabled = on,
            Effect::Ao => settings.ambient_occlusion.enabled = on,
            Effect::Reflections => settings.reflections.enabled = on,
            Effect::Gi => settings.diffuse_gi.enabled = on,
        }
    }
}
