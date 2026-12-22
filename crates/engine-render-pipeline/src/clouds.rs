//! Volumetric clouds.
//!
//! [`CLOUDS_FEATURE`] (`engine.clouds`, OpaqueEffects stage) ray-marches a
//! cloud layer between two world altitudes in a bounded number of steps:
//! Beer-Lambert extinction from coverage-remapped fractal noise times a height
//! profile, a bounded light march toward the view's first directional light
//! for self-shadowing, a dual-lobe Cornette-Shanks phase with a documented
//! multiple-scattering approximation, and the view's ambient radiance. The
//! noise drifts with a wind vector and the scene clock. [`CloudWeather`] varies the
//! clouds from region to region, and curl and erosion noise shape their edges.
//!
//! With [`CloudSettings::downscale`] the pass marches one pixel of each block per frame
//! and takes the others from the frame before or from the marched rays around them.
//!
//! The pass reads the scene colour (sky and aerial perspective already in it)
//! and the scene depth: geometry nearer than the layer hides it, geometry
//! inside it limits the march, and clouds in front of farther geometry cover
//! it. Blended surfaces drawn later get the clouds in front of them through the
//! `engine::fog` module. It runs after `engine.ssr` and `engine.atmosphere.aerial` and before
//! `engine.fog`. The feature is disabled by default and does nothing for a
//! view without [`CloudControls`] settings. See docs/rendering-clouds.md for
//! the model, placement and limits.
//!
//! The layer is flat, or curved around a planet: the one of the view's atmosphere
//! ([`CloudControls::with_atmosphere`]), else [`CloudSettings::planet_radius`]. An
//! atmosphere also gives every cloud sample the sunlight that its air lets
//! through at that altitude, and the planet hides the sun from it.
//!
//! [`CLOUD_SHADOWS_FEATURE`] (`engine.clouds.shadows`, Prepare stage) renders the
//! optical depth of the layer toward the sun into a map that shadows the sun on
//! surfaces and in the froxel fog.

mod detail;
mod gpu;
mod model;
mod settings;
mod shadow;
mod surface;
mod temporal;
mod weather;

use crate::atmosphere::gpu::{create_bind_group, uniform_buffer};
use crate::atmosphere::{AtmosphereControls, AtmosphereFrame, AtmosphereLuts, AtmosphereUniform};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{BoxResult, Context, Error, Result, ensure};
use crate::feature::{FeatureDescriptor, FeatureRegistry, PipelineFeature, Stage};
use crate::view::ViewId;
use bytemuck::Zeroable;
use engine_render_wgpu::GpuContext;
use gpu::{Gpu, PassInputs, create_gpu, draw};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use temporal::Temporal;

pub use detail::{EROSION_FREQUENCY, curl, erode};
pub use gpu::CloudUniform;
pub use model::{
    AMBIENT_BASE, BACK_ANISOTROPY, BACK_WEIGHT, CUTOFF_TRANSMITTANCE, CloudMarch, FLAT_DIRECTION,
    MAX_OCTAVES, MS_FACTOR, MS_OCTAVES, PROFILE_FALL, PROFILE_INTEGRAL, PROFILE_RISE, SUN_HORIZON,
    Shell, composite, extinction, fade, fbm, layer_interval, light_depth, march, phase, profile,
    remap, slab_transmittance, source, sun_depth, sun_visibility,
};
pub use settings::CloudSettings;
pub use shadow::{CloudShadowFeature, SHADOW_STEPS};
pub(crate) use surface::{CloudSurfaceUniform, surface_source};
pub use temporal::{MAX_HISTORY_MOVE, MAX_HISTORY_STEP};
pub use weather::{CloudWeather, LocalWeather, MAX_WEATHER_OFFSET, WEATHER_CELLS};

/// Volumetric clouds over sky and geometry (OpaqueEffects stage).
pub const CLOUDS_FEATURE: &str = "engine.clouds";
/// Shadow of the clouds on surfaces and in the froxel fog (Prepare stage). It
/// draws nothing while [`CloudSettings::shadow_strength`] is zero.
pub const CLOUD_SHADOWS_FEATURE: &str = "engine.clouds.shadows";

/// Largest absolute altitude of the layer, in metres.
pub const MAX_ALTITUDE: f32 = 1.0e7;
/// Thickest layer, in metres.
pub const MAX_THICKNESS: f32 = 1.0e5;
/// Largest density at full coverage, in 1/m.
pub const MAX_DENSITY: f32 = 1.0;
/// Largest sun or ambient intensity multiplier.
pub const MAX_INTENSITY: f32 = 1000.0;
/// Allowed noise cell sizes, in metres.
pub const NOISE_SCALE_RANGE: std::ops::RangeInclusive<f32> = 1.0..=1.0e6;
/// Allowed march distances, in metres.
pub const MAX_DISTANCE_RANGE: std::ops::RangeInclusive<f32> = 1.0..=1.0e6;
/// Largest horizon fade distance, in metres.
pub const MAX_FADE_DISTANCE: f32 = 1.0e7;
/// Most primary march steps per pixel.
pub const MAX_PRIMARY_STEPS: u32 = 96;
/// Most light-march steps per primary sample.
pub const MAX_LIGHT_STEPS: u32 = 12;
/// Allowed light-march lengths, in metres.
pub const LIGHT_DISTANCE_RANGE: std::ops::RangeInclusive<f32> = 1.0..=1.0e5;
/// Largest wind speed per axis, in m/s.
pub const MAX_WIND: f32 = 200.0;
/// Allowed distances covered by the shadow map, in metres.
pub const SHADOW_DISTANCE_RANGE: std::ops::RangeInclusive<f32> = 100.0..=1.0e5;
/// Allowed edges of the block of pixels that shares a marched ray.
pub const DOWNSCALES: [u32; 3] = [1, 2, 4];
/// Angular radius of the sun disk that a planet hides without an atmosphere, in
/// radians.
pub const SUN_RADIUS: f64 = 0.00465;
/// Smallest radius of a curved layer, in metres. A layer whose base lies deeper
/// inside the planet is flat.
const MIN_SHELL_RADIUS: f64 = 1000.0;

/// A cloud layer and where one camera sits relative to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudFrame {
    /// The cloud layer.
    pub settings: CloudSettings,
    /// Absolute camera position in world coordinates (floating origin
    /// included), metres. See [`absolute_position`].
    pub camera_position: [f64; 3],
    /// Scene clock in seconds. It drives the wind only.
    pub time: f64,
    /// The view's atmosphere: its planet and the air above the clouds.
    atmosphere: Option<AtmosphereFrame>,
}

impl CloudFrame {
    /// A validated frame.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for invalid settings, camera
    /// position or time.
    pub fn new(settings: CloudSettings, camera_position: [f64; 3], time: f64) -> Result<Self> {
        settings.validate()?;
        ensure!(
            camera_position.into_iter().all(f64::is_finite),
            "camera position must be finite"
        );
        ensure!(time.is_finite(), "cloud time must be finite");
        Ok(Self {
            settings,
            camera_position,
            time,
            atmosphere: None,
        })
    }

    /// These clouds in the air and around the planet of `atmosphere`, as the
    /// renderer draws them for [`CloudControls::with_atmosphere`]. [`march`] and
    /// [`composite`] then take the sun's irradiance above the atmosphere.
    pub fn in_atmosphere(self, atmosphere: AtmosphereFrame) -> Self {
        Self {
            atmosphere: Some(atmosphere),
            ..self
        }
    }

    /// The space of the layer around its planet.
    pub fn shell(&self) -> Shell {
        let settings = &self.settings;
        let planet = f64::from(
            self.atmosphere
                .map_or(settings.planet_radius, |a| a.settings.planet_radius),
        );
        let base = f64::from(settings.base_altitude);
        let radius = planet + base;
        Shell {
            radius: if planet > 0.0 && radius >= MIN_SHELL_RADIUS {
                radius
            } else {
                0.0
            },
            planet,
            base,
            thickness: settings.thickness(),
        }
    }

    /// Camera height above the base of the layer, in `f64`.
    pub fn camera_height(&self) -> f64 {
        self.camera_position[1] - f64::from(self.settings.base_altitude)
    }

    /// The camera in wrapped noise space (shared with the fog).
    pub fn noise_origin(&self) -> [f64; 3] {
        model::noise_origin(
            self.camera_position,
            self.settings.wind,
            self.time,
            self.settings.noise_scale,
        )
    }
}

pub use crate::fog::absolute_position;

/// Cloneable host handle holding per-view cloud settings. A view without an
/// entry draws nothing even when the feature is enabled.
#[derive(Clone, Default)]
pub struct CloudControls {
    views: Arc<RwLock<HashMap<ViewId, CloudFrame>>>,
    atmosphere: Option<AtmosphereControls>,
}

impl CloudControls {
    /// Controls whose clouds follow the atmosphere that `atmosphere` holds for the
    /// same view, if any with an `intensity` above zero: the layer curves around its
    /// planet, and each cloud sample gets the sunlight its air lets through there.
    /// Whether the atmosphere's own passes run does not matter.
    pub fn with_atmosphere(atmosphere: AtmosphereControls) -> Self {
        Self {
            views: Arc::default(),
            atmosphere: Some(atmosphere),
        }
    }

    /// Replace (`Some`) or clear (`None`) the clouds of `view`. Invalid
    /// settings leave the previous state untouched.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for an invalid frame and
    /// [`Error::Poisoned`](crate::Error::Poisoned) if the lock is poisoned.
    pub fn set(&self, view: ViewId, frame: Option<CloudFrame>) -> Result<()> {
        if let Some(frame) = frame {
            CloudFrame::new(frame.settings, frame.camera_position, frame.time)?;
        }
        let mut views = self
            .views
            .write()
            .map_err(|_| Error::Poisoned("cloud controls"))?;
        match frame {
            Some(frame) => {
                // The atmosphere comes from the linked controls when drawing.
                let frame = CloudFrame {
                    atmosphere: None,
                    ..frame
                };
                views.insert(view, frame);
            }
            None => {
                views.remove(&view);
            }
        }
        Ok(())
    }

    /// The settings of `view`, if any.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Poisoned`](crate::Error::Poisoned) if the lock is poisoned.
    pub fn get(&self, view: ViewId) -> Result<Option<CloudFrame>> {
        Ok(self
            .views
            .read()
            .map_err(|_| Error::Poisoned("cloud controls"))?
            .get(&view)
            .copied())
    }

    /// Number of views with settings.
    pub fn view_count(&self) -> usize {
        self.views.read().map_or(0, |views| views.len())
    }

    /// The clouds `view` draws, in its atmosphere; `None` without visible ones.
    fn visible(&self, view: ViewId) -> Result<Option<CloudFrame>> {
        let Some(frame) = self.get(view)? else {
            return Ok(None);
        };
        frame.settings.validate()?;
        if !frame.settings.is_visible() {
            return Ok(None);
        }
        let atmosphere = match &self.atmosphere {
            Some(controls) => controls.get(view)?,
            None => None,
        };
        Ok(Some(
            match atmosphere.filter(|a| a.settings.intensity > 0.0) {
                Some(atmosphere) => frame.in_atmosphere(atmosphere),
                None => frame,
            },
        ))
    }

    /// The tables of the atmosphere `frame` is in.
    fn luts(
        &self,
        gpu: &GpuContext,
        view: ViewId,
        frame: &CloudFrame,
    ) -> Result<Option<(AtmosphereFrame, AtmosphereLuts)>> {
        let (Some(controls), Some(atmosphere)) = (&self.atmosphere, frame.atmosphere) else {
            return Ok(None);
        };
        Ok(controls.luts(gpu, view)?.map(|luts| (atmosphere, luts)))
    }
}

/// Register [`CloudFeature`] and [`CloudShadowFeature`] (disabled by default)
/// under their reserved `engine.` names. Register them in the same registry as the
/// atmosphere and the fog so the ordering constraints apply.
///
/// # Errors
///
/// Returns [`Error::Invalid`](crate::Error::Invalid) if the feature cannot be
/// registered.
pub fn register_features(registry: &mut FeatureRegistry, controls: &CloudControls) -> Result<()> {
    registry.register_engine(CloudShadowFeature::new(controls.clone()))?;
    registry.register_engine(CloudFeature::new(controls.clone()))
}

/// Volumetric clouds over opaque geometry and sky pixels.
pub struct CloudFeature {
    controls: CloudControls,
    gpu: Option<Gpu>,
    temporal: Option<Temporal>,
}

impl CloudFeature {
    /// The feature reading its per-view settings from `controls`.
    pub fn new(controls: CloudControls) -> Self {
        Self {
            controls,
            gpu: None,
            temporal: None,
        }
    }

    /// Free the history of a view that does not use one now.
    fn release(&mut self, view: ViewId) {
        if let Some(temporal) = &mut self.temporal {
            temporal.release(view);
        }
    }
}

impl PipelineFeature for CloudFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(CLOUDS_FEATURE, Stage::OpaqueEffects)
            // The sky and the aerial perspective of geometry are already in
            // the scene colour; the fog is applied over the clouds.
            .after(crate::pipeline::names::SSR)
            .after(crate::atmosphere::ATMOSPHERE_AERIAL_FEATURE)
            .disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        self.gpu = Some(create_gpu(setup)?);
        self.temporal = Some(Temporal::new(setup)?);
        Ok(())
    }

    fn reset_history(&mut self, view: ViewId) {
        if let Some(temporal) = &mut self.temporal {
            temporal.reset(view);
        }
    }

    fn forget_view(&mut self, view: ViewId) {
        let _ = self.controls.set(view, None);
        self.release(view);
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let Some(mut frame) = self.controls.visible(ctx.view.id)? else {
            self.release(ctx.view.id);
            return Ok(());
        };
        let reduced = frame.settings.downscale > 1;
        if !reduced {
            self.release(ctx.view.id);
        }
        let gpu = self.gpu.as_ref().context("clouds not prepared")?;
        let luts = self.controls.luts(ctx.gpu, ctx.view.id, &frame)?;
        if luts.is_none() {
            frame.atmosphere = None;
        }
        let air = luts
            .as_ref()
            .map_or_else(Zeroable::zeroed, |(atmosphere, _)| {
                AtmosphereUniform::new(atmosphere)
            });
        let (transmittance, sampler) = luts
            .as_ref()
            .map_or((&gpu.no_transmittance, &gpu.no_sampler), |(_, luts)| {
                (&luts.transmittance, &luts.sampler)
            });
        let toward = ctx.shadows.and_then(|lighting| lighting.sun);
        ctx.publish_clouds(CloudSurfaceUniform::new(&frame, toward));
        let depth = ctx.depth()?.view.clone();
        let (scene, destination) = ctx.opaque_effect_io()?;
        let inputs = PassInputs {
            clouds: uniform_buffer(ctx.gpu, CLOUDS_FEATURE, &CloudUniform::new(&frame)),
            scene,
            depth,
            air: uniform_buffer(ctx.gpu, "engine.clouds atmosphere", &air),
            transmittance,
            sampler,
        };
        if reduced {
            let temporal = self.temporal.as_mut().context("clouds not prepared")?;
            temporal.encode(
                ctx.gpu,
                ctx.encoder,
                (ctx.view, ctx.view_bind_group),
                &frame,
                &inputs,
                &destination,
            );
            return Ok(());
        }
        let bind = create_bind_group(
            &ctx.gpu.device,
            CLOUDS_FEATURE,
            &gpu.layout,
            &inputs.resources(),
        );
        draw(
            ctx.encoder,
            CLOUDS_FEATURE,
            &gpu.pipeline,
            [ctx.view_bind_group, &bind],
            &[&destination],
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
