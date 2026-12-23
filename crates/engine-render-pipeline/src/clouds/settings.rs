//! The authored parameters of a cloud layer: shape, light, march, weather, and their
//! ranges.

use super::weather::CloudWeather;
use super::{
    DOWNSCALES, LIGHT_DISTANCE_RANGE, MAX_ALTITUDE, MAX_DENSITY, MAX_DISTANCE_RANGE,
    MAX_FADE_DISTANCE, MAX_INTENSITY, MAX_LIGHT_STEPS, MAX_OCTAVES, MAX_PRIMARY_STEPS,
    MAX_THICKNESS, MAX_WIND, NOISE_SCALE_RANGE, SHADOW_DISTANCE_RANGE,
};
use crate::atmosphere::PLANET_RADIUS_RANGE;
use crate::error::{Result, ensure};

/// Whether `v` is finite and in `0..=max`.
pub(super) fn within(v: f32, max: f32) -> bool {
    v.is_finite() && (0.0..=max).contains(&v)
}

/// Physical and noise parameters of one cloud layer. Lengths are metres,
/// rates 1/m, altitudes are world heights (floating origin included).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudSettings {
    /// Altitude of the bottom of the layer.
    pub base_altitude: f32,
    /// Altitude of the top of the layer; must exceed `base_altitude`.
    pub top_altitude: f32,
    /// Extinction at full density, 1/m; zero disables the clouds.
    pub density: f32,
    /// Fraction of the layer that holds cloud, `0..=1`; zero disables them.
    pub coverage: f32,
    /// Scattering albedo per channel (clouds are close to one).
    pub albedo: [f32; 3],
    /// Forward Cornette-Shanks asymmetry in `-0.99..=0.99`.
    pub anisotropy: f32,
    /// Multiplies the sun in-scatter.
    pub sun_intensity: f32,
    /// Multiplies the ambient in-scatter.
    pub ambient_intensity: f32,
    /// Whether the cheap multiple-scattering approximation brightens the
    /// cloud interior.
    pub multiple_scattering: bool,
    /// Strength of the noise `mix(1, fbm, amount)`; zero is a uniform layer.
    pub noise_amount: f32,
    /// Size of the base noise cell, metres.
    pub noise_scale: f32,
    /// Noise octaves, `1..=4`.
    pub noise_octaves: u32,
    /// Selects one of the noise patterns.
    pub noise_seed: u32,
    /// Wind that advects the noise, m/s.
    pub wind: [f32; 3],
    /// Distance the primary march covers at most, metres.
    pub max_distance: f32,
    /// Horizon fade: cloud opacity is scaled by `exp(-entry / fade_distance)`;
    /// zero turns it off.
    pub fade_distance: f32,
    /// Midpoint samples per pixel, `1..=96`.
    pub primary_steps: u32,
    /// Midpoint samples toward the sun per primary sample, `1..=12`.
    pub light_steps: u32,
    /// Length of the light march, metres.
    pub light_distance: f32,
    /// Radius of the planet the layer curves around, metres; its surface is world
    /// `y = 0`. Zero is a flat layer. A view with an atmosphere uses that planet
    /// instead ([`CloudControls::with_atmosphere`](super::CloudControls::with_atmosphere)).
    pub planet_radius: f32,
    /// Share of the direct sunlight the shadow of an opaque cloud removes, `0..=1`;
    /// zero turns the shadows off.
    pub shadow_strength: f32,
    /// Distance from the camera, across the sun's direction, that the shadow map
    /// covers, metres.
    pub shadow_distance: f32,
    /// How far a divergence-free swirl shifts the noise, `0..=1`: at one by a fifth of
    /// a noise cell on average, rarely by more than one and at most by two to three.
    /// Zero turns it off.
    pub curl: f32,
    /// How deep fine noise eats into the edges of the clouds, `0..=1`; zero turns it
    /// off. It never adds cloud.
    pub erosion: f32,
    /// Regions of heavier and lighter cloud; `None` is the same weather everywhere.
    pub weather: Option<CloudWeather>,
    /// Edge in pixels of the block that shares one marched ray per frame: 1 marches
    /// every pixel, 2 or 4 a quarter or a sixteenth of them.
    pub downscale: u32,
    /// Whether a `downscale` above one fills the pixels it did not march from the
    /// frames before. Without it they are only interpolated.
    pub temporal: bool,
}

impl Default for CloudSettings {
    fn default() -> Self {
        Self {
            base_altitude: 1500.0,
            top_altitude: 3500.0,
            density: 0.004,
            coverage: 0.5,
            albedo: [1.0; 3],
            anisotropy: 0.6,
            sun_intensity: 1.0,
            ambient_intensity: 1.0,
            multiple_scattering: true,
            noise_amount: 1.0,
            noise_scale: 1500.0,
            noise_octaves: 3,
            noise_seed: 0,
            wind: [0.0; 3],
            max_distance: 40_000.0,
            fade_distance: 0.0,
            primary_steps: 48,
            light_steps: 6,
            light_distance: 800.0,
            planet_radius: 0.0,
            shadow_strength: 0.0,
            shadow_distance: 10_000.0,
            curl: 0.0,
            erosion: 0.0,
            weather: None,
            downscale: 1,
            temporal: true,
        }
    }
}

impl CloudSettings {
    /// Layer thickness in metres, computed in `f64`.
    pub fn thickness(&self) -> f64 {
        f64::from(self.top_altitude) - f64::from(self.base_altitude)
    }

    /// Check every setting against its documented range.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for a value that is not
    /// finite or out of range.
    pub fn validate(&self) -> Result<()> {
        self.validate_medium()?;
        self.validate_noise()?;
        self.validate_march()
    }

    /// The shape of the layer, its density and its light.
    fn validate_medium(&self) -> Result<()> {
        ensure!(
            self.base_altitude.is_finite()
                && self.top_altitude.is_finite()
                && self.base_altitude.abs() <= MAX_ALTITUDE
                && self.top_altitude.abs() <= MAX_ALTITUDE,
            "cloud altitudes must be within +-1e7 metres"
        );
        ensure!(
            self.thickness() >= 1.0 && self.thickness() <= f64::from(MAX_THICKNESS),
            "cloud top must exceed the base by 1 to 1e5 metres"
        );
        ensure!(
            within(self.density, MAX_DENSITY),
            "cloud density must be 0..=1 per metre"
        );
        ensure!(within(self.coverage, 1.0), "cloud coverage must be 0..=1");
        ensure!(
            self.albedo.into_iter().all(|v| within(v, 1.0)),
            "cloud albedo must be 0..=1 per channel"
        );
        ensure!(
            self.anisotropy.is_finite() && self.anisotropy.abs() <= 0.99,
            "cloud anisotropy must be -0.99..=0.99"
        );
        ensure!(
            within(self.sun_intensity, MAX_INTENSITY)
                && within(self.ambient_intensity, MAX_INTENSITY),
            "cloud sun and ambient intensity must be 0..=1000"
        );
        ensure!(
            self.planet_radius == 0.0 || PLANET_RADIUS_RANGE.contains(&self.planet_radius),
            "cloud planet radius must be zero or 1e3..=1e8 metres"
        );
        Ok(())
    }

    /// The noise, the wind and the weather.
    fn validate_noise(&self) -> Result<()> {
        ensure!(
            within(self.noise_amount, 1.0),
            "cloud noise amount must be 0..=1"
        );
        ensure!(
            self.noise_scale.is_finite() && NOISE_SCALE_RANGE.contains(&self.noise_scale),
            "cloud noise scale must be 1..=1e6 metres"
        );
        ensure!(
            (1..=MAX_OCTAVES).contains(&self.noise_octaves),
            "cloud noise octaves must be 1..=4"
        );
        ensure!(
            self.wind
                .into_iter()
                .all(|v| v.is_finite() && v.abs() <= MAX_WIND),
            "cloud wind must be within +-200 m/s per axis"
        );
        ensure!(within(self.curl, 1.0), "cloud curl must be 0..=1");
        ensure!(within(self.erosion, 1.0), "cloud erosion must be 0..=1");
        self.weather.map_or(Ok(()), |weather| weather.validate())
    }

    /// The marches and the shadow map.
    fn validate_march(&self) -> Result<()> {
        ensure!(
            self.max_distance.is_finite() && MAX_DISTANCE_RANGE.contains(&self.max_distance),
            "cloud max distance must be 1..=1e6 metres"
        );
        ensure!(
            within(self.fade_distance, MAX_FADE_DISTANCE),
            "cloud fade distance must be 0..=1e7 metres"
        );
        ensure!(
            (1..=MAX_PRIMARY_STEPS).contains(&self.primary_steps),
            "cloud primary steps must be 1..=96"
        );
        ensure!(
            (1..=MAX_LIGHT_STEPS).contains(&self.light_steps),
            "cloud light steps must be 1..=12"
        );
        ensure!(
            self.light_distance.is_finite() && LIGHT_DISTANCE_RANGE.contains(&self.light_distance),
            "cloud light distance must be 1..=1e5 metres"
        );
        ensure!(
            within(self.shadow_strength, 1.0),
            "cloud shadow strength must be 0..=1"
        );
        ensure!(
            SHADOW_DISTANCE_RANGE.contains(&self.shadow_distance),
            "cloud shadow distance must be 100..=1e5 metres"
        );
        ensure!(
            DOWNSCALES.contains(&self.downscale),
            "cloud downscale must be 1, 2 or 4"
        );
        Ok(())
    }

    /// Whether these clouds change any pixel at all.
    pub fn is_visible(&self) -> bool {
        self.density > 0.0 && self.coverage > 0.0
    }
}
