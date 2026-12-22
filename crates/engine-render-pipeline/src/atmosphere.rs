//! Physically based atmospheric sky and aerial perspective.
//!
//! Four built-in features share one model (Rayleigh, Mie and ozone around a
//! sphere of configurable radius, driven by the view's first [`MAX_SUNS`]
//! directional lights, all scattering orders):
//!
//! * [`ATMOSPHERE_FEATURE`] (`engine.atmosphere`, Sky stage): sky radiance, the
//!   planet below the horizon and the sun disks, added where scene depth is still
//!   at the far plane.
//! * [`ATMOSPHERE_AERIAL_FEATURE`] (`engine.atmosphere.aerial`, OpaqueEffects
//!   stage): opaque geometry becomes `scene * transmittance + in-scatter`
//!   along its view distance.
//! * [`ATMOSPHERE_LIGHTING_FEATURE`] (`engine.atmosphere.lighting`, Prepare
//!   stage): the sky as ambient light, image-based lighting and reflections of
//!   surfaces. On with `engine.atmosphere` unless the view says otherwise.
//! * [`ATMOSPHERE_AERIAL_VOLUME_FEATURE`] (`engine.atmosphere.aerial.volume`,
//!   Prepare stage): aerial perspective for blended meshes. On with
//!   `engine.atmosphere.aerial` unless the view says otherwise.
//!
//! All read precomputed tables ([`AtmosphereLuts`]): transmittance and multiple
//! scattering, baked when a view's medium changes, and the sky feature's sky-view
//! table of each sun, rendered each frame. [`AtmosphereFrame::attenuate_sun`] applies the
//! same extinction to the sunlight that reaches surfaces.
//!
//! The features are disabled by default and do nothing for a view without
//! [`AtmosphereControls`] settings, so absent settings leave output unchanged.
//! See docs/rendering-atmosphere.md for the model, placement and limits.

mod gpu;
mod lighting;
mod luts;
mod model;
mod passes;
mod reference;

use crate::error::{Error, Result, ensure};
use crate::feature::{FeatureOverrides, FeatureRegistry};
use crate::lights::{LightKind, LightList};
use crate::view::ViewId;
use engine_render_wgpu::GpuContext;
use luts::LutStore;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

pub use gpu::AtmosphereUniform;
pub(crate) use gpu::lookup_source;
pub use lighting::{AerialVolumeFeature, SkyLightingFeature};
pub use luts::{AtmosphereLuts, LutImages};
pub use model::{
    AERIAL_STEPS, BLOCKED_DEPTH, MAX_RADIANCE, MAX_SCATTER_RATIO, MAX_SUNS, MIN_SUN_RADIUS,
    MULTI_DIRECTIONS, MULTI_SCATTERING_SIZE, MULTI_STEPS, Medium, SKY_STEPS, SKY_VIEW_SIZE,
    SUN_STEPS, TRANSMITTANCE_SIZE, dot, interval, mie_phase, normalize, path_transmittance,
    rayleigh_phase, sun_depth, sunlight,
};
pub use passes::{AerialPerspectiveFeature, AtmosphereFeature};
pub use reference::{SkyModel, aerial, sky_radiance};

/// Sky, planet and sun disks (Sky stage).
pub const ATMOSPHERE_FEATURE: &str = "engine.atmosphere";
/// Aerial perspective on opaque geometry (OpaqueEffects stage).
pub const ATMOSPHERE_AERIAL_FEATURE: &str = "engine.atmosphere.aerial";
/// The sky in ambient light, image-based lighting and reflections (Prepare stage).
pub const ATMOSPHERE_LIGHTING_FEATURE: &str = "engine.atmosphere.lighting";
/// Aerial perspective on blended meshes (Prepare stage).
pub const ATMOSPHERE_AERIAL_VOLUME_FEATURE: &str = "engine.atmosphere.aerial.volume";
/// `(pass, input)`: a view that enables the pass runs the feature that hands the
/// same atmosphere to lit and blended surfaces, unless it sets that one itself.
pub(crate) const SURFACE_INPUTS: [(&str, &str); 2] = [
    (ATMOSPHERE_FEATURE, ATMOSPHERE_LIGHTING_FEATURE),
    (ATMOSPHERE_AERIAL_FEATURE, ATMOSPHERE_AERIAL_VOLUME_FEATURE),
];

/// Smallest and largest planet radius, in metres.
pub const PLANET_RADIUS_RANGE: std::ops::RangeInclusive<f32> = 1.0e3..=1.0e8;
/// Smallest and largest atmosphere thickness, in metres.
pub const THICKNESS_RANGE: std::ops::RangeInclusive<f64> = 100.0..=1.0e7;
/// Largest scattering or absorption coefficient, in 1/m.
pub const MAX_COEFFICIENT: f32 = 1.0e-2;
/// Allowed scale heights, in metres.
pub const SCALE_HEIGHT_RANGE: std::ops::RangeInclusive<f32> = 1.0..=1.0e6;
/// Largest sun angular diameter, in radians (about 28.6 degrees).
pub const MAX_SUN_DIAMETER: f32 = 0.5;
/// Largest intensity multiplier.
pub const MAX_INTENSITY: f32 = 1000.0;
/// Largest aerial-perspective distance scale.
pub const MAX_AERIAL_SCALE: f32 = 1000.0;
/// Highest camera altitude the shader sees, in metres; its square stays far
/// inside `f32`.
const MAX_SHADER_ALTITUDE: f64 = 1.0e12;
/// Largest sun irradiance kept per channel, in shading units.
const MAX_SUN_IRRADIANCE: f64 = 1.0e20;

/// Physical parameters of one atmosphere. Lengths are metres, coefficients
/// 1/m. Defaults are an Earth-like atmosphere (Hillaire 2020 coefficients).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AtmosphereSettings {
    /// Radius of the planet surface.
    pub planet_radius: f32,
    /// Radius of the top of the atmosphere; must exceed `planet_radius`.
    pub atmosphere_radius: f32,
    /// Rayleigh scattering at the ground, per colour channel.
    pub rayleigh_scattering: [f32; 3],
    /// Altitude over which Rayleigh density falls by `1/e`.
    pub rayleigh_scale_height: f32,
    /// Mie scattering at the ground.
    pub mie_scattering: f32,
    /// Mie absorption at the ground.
    pub mie_absorption: f32,
    /// Altitude over which Mie density falls by `1/e`.
    pub mie_scale_height: f32,
    /// Cornette-Shanks asymmetry in `-0.99..=0.99` (positive: forward).
    pub mie_anisotropy: f32,
    /// Ozone absorption at the centre of its tent-shaped layer.
    pub ozone_absorption: [f32; 3],
    /// Altitude of the ozone layer's centre.
    pub ozone_center_height: f32,
    /// Distance from the layer centre to where ozone density reaches zero.
    pub ozone_width: f32,
    /// Diffuse reflectance of the ground, per channel.
    pub ground_albedo: [f32; 3],
    /// Angular diameter of every sun disk in radians; zero hides the disks.
    pub sun_angular_diameter: f32,
    /// Multiplies the sun irradiance seen by sky, ground and aerial scattering.
    pub intensity: f32,
    /// Multiplies geometry distance for aerial perspective; zero disables it,
    /// one is physical.
    pub aerial_perspective_scale: f32,
}

impl Default for AtmosphereSettings {
    fn default() -> Self {
        Self {
            planet_radius: 6_360_000.0,
            atmosphere_radius: 6_460_000.0,
            rayleigh_scattering: [5.802e-6, 13.558e-6, 33.1e-6],
            rayleigh_scale_height: 8000.0,
            mie_scattering: 3.996e-6,
            mie_absorption: 0.444e-6,
            mie_scale_height: 1200.0,
            mie_anisotropy: 0.8,
            ozone_absorption: [0.650e-6, 1.881e-6, 0.085e-6],
            ozone_center_height: 25_000.0,
            ozone_width: 15_000.0,
            ground_albedo: [0.3; 3],
            sun_angular_diameter: 0.0093,
            intensity: 1.0,
            aerial_perspective_scale: 1.0,
        }
    }
}

impl AtmosphereSettings {
    /// Atmosphere thickness in metres, computed in `f64` so a thin shell on a
    /// large planet keeps its precision.
    pub fn thickness(&self) -> f64 {
        f64::from(self.atmosphere_radius) - f64::from(self.planet_radius)
    }

    /// Check every parameter against its documented range.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a value that is not finite or out of range.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.planet_radius.is_finite()
                && self.atmosphere_radius.is_finite()
                && PLANET_RADIUS_RANGE.contains(&self.planet_radius),
            "planet radius must be 1e3..=1e8 metres"
        );
        ensure!(
            THICKNESS_RANGE.contains(&self.thickness()),
            "atmosphere radius must exceed the planet radius by 100 m to 1e7 m"
        );
        let coefficient = |v: f32| v.is_finite() && (0.0..=MAX_COEFFICIENT).contains(&v);
        ensure!(
            self.rayleigh_scattering.into_iter().all(coefficient)
                && coefficient(self.mie_scattering)
                && coefficient(self.mie_absorption)
                && self.ozone_absorption.into_iter().all(coefficient),
            "scattering and absorption coefficients must be 0..=0.01 per metre"
        );
        ensure!(
            SCALE_HEIGHT_RANGE.contains(&self.rayleigh_scale_height)
                && SCALE_HEIGHT_RANGE.contains(&self.mie_scale_height),
            "scale heights must be 1..=1e6 metres"
        );
        ensure!(
            self.mie_anisotropy.is_finite() && self.mie_anisotropy.abs() <= 0.99,
            "Mie anisotropy must be -0.99..=0.99"
        );
        ensure!(
            self.ozone_center_height.is_finite()
                && (0.0..=1.0e7).contains(&self.ozone_center_height)
                && self.ozone_width.is_finite()
                && (1.0..=1.0e7).contains(&self.ozone_width),
            "ozone layer centre must be 0..=1e7 metres and its width 1..=1e7 metres"
        );
        ensure!(
            self.ground_albedo
                .into_iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(&v)),
            "ground albedo must be 0..=1 per channel"
        );
        ensure!(
            self.sun_angular_diameter.is_finite()
                && (0.0..=MAX_SUN_DIAMETER).contains(&self.sun_angular_diameter),
            "sun angular diameter must be 0..=0.5 radians"
        );
        ensure!(
            self.intensity.is_finite() && (0.0..=MAX_INTENSITY).contains(&self.intensity),
            "atmosphere intensity must be 0..=1000"
        );
        ensure!(
            self.aerial_perspective_scale.is_finite()
                && (0.0..=MAX_AERIAL_SCALE).contains(&self.aerial_perspective_scale),
            "aerial perspective scale must be 0..=1000"
        );
        Ok(())
    }
}

/// An atmosphere and where one camera sits in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AtmosphereFrame {
    /// The atmosphere.
    pub settings: AtmosphereSettings,
    /// Camera altitude above the planet surface (world `y = 0`), in metres.
    /// Computed from absolute coordinates: see [`absolute_altitude`].
    pub camera_altitude: f64,
    /// Irradiance of each sun above the atmosphere (linear RGB, shading units)
    /// for the sky, planet and aerial scattering: one entry per directional
    /// light of the view, in list order, zero where there is none. `None` uses
    /// the lights as they are. Set by [`Self::attenuate_sun`].
    pub sun_irradiance: Option<[[f32; 3]; MAX_SUNS]>,
}

impl AtmosphereFrame {
    /// A validated frame whose suns are the view's first [`MAX_SUNS`] directional
    /// lights as they are.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for invalid `settings` or a non-finite altitude.
    pub fn new(settings: AtmosphereSettings, camera_altitude: f64) -> Result<Self> {
        let frame = Self {
            settings,
            camera_altitude,
            sun_irradiance: None,
        };
        frame.validate()?;
        Ok(frame)
    }

    /// Check the settings, the altitude and the sun irradiance.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for invalid settings, a non-finite altitude or
    /// a sun irradiance that is negative or not finite.
    pub fn validate(&self) -> Result<()> {
        self.settings.validate()?;
        ensure!(
            self.camera_altitude.is_finite(),
            "camera altitude must be finite"
        );
        ensure!(
            self.sun_irradiance
                .is_none_or(|suns| suns.iter().flatten().all(|v| v.is_finite() && *v >= 0.0)),
            "sun irradiance must be finite and nonnegative"
        );
        Ok(())
    }

    /// The `f64` medium of the settings.
    pub fn medium(&self) -> Medium {
        Medium::new(&self.settings)
    }

    /// Camera altitude as the shader sees it: never below the surface, at most
    /// 1e12 m.
    pub fn shader_altitude(&self) -> f32 {
        self.camera_altitude.clamp(0.0, MAX_SHADER_ALTITUDE) as f32
    }

    /// Redden the direct sunlight on surfaces: multiply the colour of each of the
    /// first [`MAX_SUNS`] directional lights of `lights` (the suns) by the fraction
    /// of its light that reaches the camera's altitude ([`sunlight`]), and keep
    /// the unattenuated irradiance in [`Self::sun_irradiance`] for the sky, which
    /// applies the extinction along its own paths. A light that shines from below
    /// the horizon, such as an upward fill light, reaches no surface.
    ///
    /// Call it once on a frame's light list, before rendering with it. Without a
    /// directional light, or with zero `intensity` (which turns the atmosphere
    /// off), nothing changes.
    pub fn attenuate_sun(&mut self, lights: &mut LightList) {
        if self.settings.intensity <= 0.0 {
            return;
        }
        let suns = lights
            .lights
            .iter_mut()
            .filter(|light| light.kind() == LightKind::Directional);
        let mut irradiance = [[0.0; 3]; MAX_SUNS];
        let mut found = false;
        for (kept, sun) in irradiance.iter_mut().zip(suns) {
            found = true;
            *kept = (sun.color.as_dvec3() * f64::from(sun.intensity))
                .to_array()
                .map(|v| v.min(MAX_SUN_IRRADIANCE) as f32);
            // Without a direction (an invalid light) there is no path to follow.
            let Some(toward) = (-sun.direction.as_dvec3()).try_normalize() else {
                continue;
            };
            let reached = sunlight(
                &self.medium(),
                f64::from(self.shader_altitude()),
                toward.to_array(),
                0.5 * f64::from(self.settings.sun_angular_diameter),
            );
            sun.color *= glam::DVec3::from_array(reached).as_vec3();
        }
        if found {
            self.sun_irradiance = Some(irradiance);
        }
    }
}

/// Absolute camera altitude under a floating origin: the applied origin's `y`
/// plus the camera's origin-relative `y`, summed in `f64` before narrowing, so
/// rebasing never changes the sky.
pub fn absolute_altitude(applied_origin_y: f64, camera_local_y: f32) -> f64 {
    applied_origin_y + f64::from(camera_local_y)
}

/// Cloneable host handle holding per-view atmosphere settings and the tables
/// baked from them. A view without an entry draws nothing even when its
/// features are enabled.
///
/// The tables live on one device at a time: using one handle with pipelines on
/// two devices works, but bakes them again at every switch.
#[derive(Clone, Default)]
pub struct AtmosphereControls {
    views: Arc<RwLock<HashMap<ViewId, AtmosphereFrame>>>,
    luts: Arc<Mutex<LutStore>>,
}

impl AtmosphereControls {
    /// Replace (`Some`) or clear (`None`, which also releases its tables) the
    /// settings of `view`. Invalid settings leave the previous state untouched.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for an invalid frame and [`Error::Poisoned`] if the
    /// lock is poisoned.
    pub fn set(&self, view: ViewId, frame: Option<AtmosphereFrame>) -> Result<()> {
        if let Some(frame) = &frame {
            frame.validate()?;
        }
        let mut views = self
            .views
            .write()
            .map_err(|_| Error::Poisoned("atmosphere controls"))?;
        match frame {
            Some(frame) => {
                views.insert(view, frame);
            }
            None => {
                views.remove(&view);
                // A poisoned store holds only tables, which are safe to drop.
                self.luts
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .forget(view);
            }
        }
        Ok(())
    }

    /// The settings of `view`, if any.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Poisoned`] if the lock is poisoned.
    pub fn get(&self, view: ViewId) -> Result<Option<AtmosphereFrame>> {
        Ok(self
            .views
            .read()
            .map_err(|_| Error::Poisoned("atmosphere controls"))?
            .get(&view)
            .copied())
    }

    /// Number of views with settings.
    pub fn view_count(&self) -> usize {
        self.views.read().map_or(0, |views| views.len())
    }

    /// The baked tables of `view`'s medium, or `None` without settings. The
    /// first call after the medium changed records and submits the bake, so
    /// commands submitted later read finished tables; other calls return the
    /// existing ones.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Poisoned`] if a lock is poisoned.
    pub fn luts(&self, gpu: &GpuContext, view: ViewId) -> Result<Option<AtmosphereLuts>> {
        let Some(frame) = self.get(view)? else {
            return Ok(None);
        };
        Ok(Some(self.lock_luts()?.bake(gpu, view, &frame)))
    }

    fn lock_luts(&self) -> Result<std::sync::MutexGuard<'_, LutStore>> {
        self.luts
            .lock()
            .map_err(|_| Error::Poisoned("atmosphere tables"))
    }
}

/// Register [`AtmosphereFeature`], [`AerialPerspectiveFeature`],
/// [`SkyLightingFeature`] and [`AerialVolumeFeature`] (all disabled by default)
/// under their reserved `engine.` names.
///
/// # Errors
///
/// Returns [`Error::Invalid`] if a name is already registered or the registry
/// limit or ordering constraints are violated.
pub fn register_features(
    registry: &mut FeatureRegistry,
    controls: &AtmosphereControls,
) -> Result<()> {
    registry.register_engine(AtmosphereFeature::new(controls.clone()))?;
    registry.register_engine(AerialPerspectiveFeature::new(controls.clone()))?;
    registry.register_engine(SkyLightingFeature::new(controls.clone()))?;
    registry.register_engine(AerialVolumeFeature::new(controls.clone()))
}

/// Enable [`ATMOSPHERE_LIGHTING_FEATURE`] with [`ATMOSPHERE_FEATURE`] and
/// [`ATMOSPHERE_AERIAL_VOLUME_FEATURE`] with [`ATMOSPHERE_AERIAL_FEATURE`] in
/// `overrides`, as every rendered view does. A value already set wins, and a
/// feature missing from `registry` is left out.
pub fn enable_surface_inputs(registry: &FeatureRegistry, overrides: &mut FeatureOverrides) {
    for (pass, input) in SURFACE_INPUTS {
        if overrides.get(pass) == Some(true) && registry.descriptor(input).is_some() {
            overrides.0.entry(input.to_owned()).or_insert(true);
        }
    }
}

#[cfg(test)]
mod tests;
