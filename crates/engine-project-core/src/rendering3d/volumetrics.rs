//! Atmosphere, height fog and volumetric cloud layers of a camera.
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

/// Sky, planet and sun disk of the authored atmosphere (Sky stage).
pub const ATMOSPHERE_FEATURE: &str = "engine.atmosphere";
/// Aerial perspective of the authored atmosphere (OpaqueEffects stage).
pub const ATMOSPHERE_AERIAL_FEATURE: &str = "engine.atmosphere.aerial";

/// Optional physically based atmosphere for one camera. Absent means off.
/// Lengths are metres and coefficients 1/m; the defaults are an Earth-like
/// atmosphere. The suns are the scene's first four directional lights, and the
/// camera altitude is its absolute height above world `y = 0` (the applied
/// floating origin included). See docs/rendering-atmosphere.md.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Atmosphere3D {
    /// Radius of the planet.
    pub planet_radius: f32,
    /// Radius of the top of the atmosphere; must exceed `planet_radius`.
    pub atmosphere_radius: f32,
    /// Rayleigh scattering coefficients.
    pub rayleigh_scattering: [f32; 3],
    /// Rayleigh scale height.
    pub rayleigh_scale_height: f32,
    /// Mie scattering coefficient.
    pub mie_scattering: f32,
    /// Mie absorption coefficient.
    pub mie_absorption: f32,
    /// Mie scale height.
    pub mie_scale_height: f32,
    /// Mie phase anisotropy.
    pub mie_anisotropy: f32,
    /// Ozone absorption coefficients.
    pub ozone_absorption: [f32; 3],
    /// Altitude of the ozone layer's centre.
    pub ozone_center_height: f32,
    /// Thickness of the ozone layer.
    pub ozone_width: f32,
    /// Albedo of the ground.
    pub ground_albedo: [f32; 3],
    /// Angular diameter of the sun disk in radians; zero hides the disk.
    pub sun_angular_diameter: f32,
    /// Multiplier on the sun irradiance seen by the atmosphere.
    pub intensity: f32,
    /// Multiplier on geometry distance for aerial perspective; zero disables it.
    pub aerial_perspective_scale: f32,
}

impl Default for Atmosphere3D {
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

/// Height fog with wind-advected noise on opaque geometry and sky pixels
/// (OpaqueEffects stage).
pub const FOG_FEATURE: &str = "engine.fog";

/// Most noise steps per pixel.
pub const MAX_FOG_NOISE_STEPS: u32 = 64;

/// Optional participating-medium fog for one camera. Absent means off.
/// Lengths are metres and rates 1/m. The sun is the scene's first directional
/// light (shared with the atmosphere); the wind advects the noise with the
/// runtime's scene clock. See docs/rendering-fog.md.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Fog3D {
    /// Extinction at `base_height`, 1/m; zero disables the fog.
    pub density: f32,
    /// Exponential decay of the density with height, 1/m (zero: uniform).
    pub height_falloff: f32,
    /// World height at which the density equals `density`, metres.
    pub base_height: f32,
    /// Scattering albedo (fog colour under white light), per channel.
    pub albedo: [f32; 3],
    /// Cornette-Shanks asymmetry in `-0.99..=0.99`; positive scatters forward.
    pub anisotropy: f32,
    /// Multiplier on the in-scatter of the directional lights.
    pub sun_intensity: f32,
    /// Multiplier on the in-scatter of the view's ambient radiance.
    pub ambient_intensity: f32,
    /// Distance integrated for sky (far-plane) pixels; zero leaves the sky.
    pub sky_distance: f32,
    /// Strength of the noise modulation `1 +- amount`; zero turns noise off.
    pub noise_amount: f32,
    /// Noise cell size, metres.
    pub noise_scale: f32,
    /// Distance from the camera marched with noise.
    pub noise_distance: f32,
    /// Noise segments per pixel, `1..=64`.
    pub noise_steps: u32,
    /// Selects one of the noise patterns.
    pub noise_seed: u32,
    /// Wind that advects the noise, m/s per axis.
    pub wind: [f32; 3],
}

impl Default for Fog3D {
    fn default() -> Self {
        Self {
            density: 0.01,
            height_falloff: 0.1,
            base_height: 0.0,
            albedo: [0.8, 0.85, 0.9],
            anisotropy: 0.3,
            sun_intensity: 1.0,
            ambient_intensity: 1.0,
            sky_distance: 10_000.0,
            noise_amount: 0.0,
            noise_scale: 20.0,
            noise_distance: 300.0,
            noise_steps: 16,
            noise_seed: 0,
            wind: [0.0; 3],
        }
    }
}

/// Volumetric clouds over opaque geometry and sky pixels (OpaqueEffects
/// stage, after aerial perspective and before fog).
pub const CLOUDS_FEATURE: &str = "engine.clouds";
/// Shadow of the clouds on surfaces and in the fog (Prepare stage).
pub const CLOUD_SHADOWS_FEATURE: &str = "engine.clouds.shadows";

/// Most primary march steps per pixel.
pub const MAX_CLOUD_PRIMARY_STEPS: u32 = 96;
/// Most light-march steps per primary sample.
pub const MAX_CLOUD_LIGHT_STEPS: u32 = 12;
/// Most cloud noise octaves.
pub const MAX_CLOUD_OCTAVES: u32 = 4;

/// Allowed sizes of a weather system, in base noise cells.
pub const CLOUD_WEATHER_CELLS: [u32; 6] = [2, 4, 8, 16, 32, 64];
/// Allowed edges in pixels of the block that shares a marched cloud ray.
pub const CLOUD_DOWNSCALES: [u32; 3] = [1, 2, 4];

/// Regional weather of a cloud layer: slow noise that makes some places fairer and others
/// more overcast. It drifts with the wind of the clouds. See docs/rendering-clouds.md.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CloudWeather3D {
    /// Size of a weather system in base noise cells: one of [`CLOUD_WEATHER_CELLS`].
    pub cells: u32,
    /// Share by which the coverage falls in fair and rises in overcast places, `0..=1`.
    pub coverage_variation: f32,
    /// Share by which the density falls and rises, `0..=1`.
    pub density_variation: f32,
    /// Share of the layer's thickness that the cloud tops lose in the fairest places,
    /// `0..=1`.
    pub height_variation: f32,
    /// Selects one of the weather patterns.
    pub seed: u32,
    /// Moves the pattern along world x and z, metres.
    pub offset: [f32; 2],
}

impl Default for CloudWeather3D {
    fn default() -> Self {
        Self {
            cells: 16,
            coverage_variation: 0.6,
            density_variation: 0.0,
            height_variation: 0.4,
            seed: 0,
            offset: [0.0; 2],
        }
    }
}

impl CloudWeather3D {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `camera3d.clouds.weather.invalid` when a value is out of range.
    pub fn validate(&self) -> Result<()> {
        let share = |v: f32| (0.0..=1.0).contains(&v);
        if !CLOUD_WEATHER_CELLS.contains(&self.cells)
            || !share(self.coverage_variation)
            || !share(self.density_variation)
            || !share(self.height_variation)
            || !self
                .offset
                .into_iter()
                .all(|v| (-1.0e7..=1.0e7).contains(&v))
        {
            return Err(Error::new(
                "camera3d.clouds.weather.invalid",
                "Cloud weather needs cells of 2, 4, 8, 16, 32 or 64, coverage, density and height variation 0..1 and an offset within 1e7 m per axis, all finite",
            ));
        }
        Ok(())
    }
}

/// Optional volumetric cloud layer for one camera. Absent means off. Altitudes
/// are world heights in metres (the floating origin is included), rates 1/m.
/// The sun is the scene's first directional light; the wind advects the noise
/// with the runtime's scene clock. See docs/rendering-clouds.md.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Clouds3D {
    /// Altitude of the bottom of the layer.
    pub base_altitude: f32,
    /// Altitude of the top of the layer; must exceed `base_altitude`.
    pub top_altitude: f32,
    /// Extinction at full density, 1/m; zero disables the clouds.
    pub density: f32,
    /// Fraction of the layer that holds cloud, `0..=1`; zero disables them.
    pub coverage: f32,
    /// Scattering albedo per channel.
    pub albedo: [f32; 3],
    /// Forward Cornette-Shanks asymmetry in `-0.99..=0.99`.
    pub anisotropy: f32,
    /// Multiplier on the in-scatter of the sun.
    pub sun_intensity: f32,
    /// Multiplier on the in-scatter of the view's ambient radiance.
    pub ambient_intensity: f32,
    /// Whether the cheap multiple-scattering approximation is added.
    pub multiple_scattering: bool,
    /// Strength of the noise `mix(1, fbm, amount)`; zero is a uniform layer.
    pub noise_amount: f32,
    /// Size of the base noise cell, metres.
    pub noise_scale: f32,
    /// Noise octaves, `1..=4`.
    pub noise_octaves: u32,
    /// Selects one of the noise patterns.
    pub noise_seed: u32,
    /// Wind that advects the noise, m/s per axis.
    pub wind: [f32; 3],
    /// Distance the primary march covers at most, metres.
    pub max_distance: f32,
    /// Horizon fade distance, metres; zero turns the fade off.
    pub fade_distance: f32,
    /// Primary march samples per pixel, `1..=96`.
    pub primary_steps: u32,
    /// Light-march samples per primary sample, `1..=12`.
    pub light_steps: u32,
    /// Length of the light march, metres.
    pub light_distance: f32,
    /// Radius of the planet the layer curves around, metres; zero is a flat layer.
    /// A camera with an atmosphere uses that planet instead.
    pub planet_radius: f32,
    /// Share of the direct sunlight an opaque cloud removes from surfaces and fog,
    /// `0..=1`; zero turns the cloud shadows off.
    pub shadow_strength: f32,
    /// Distance around the camera that the cloud shadows cover, metres.
    pub shadow_distance: f32,
    /// How far a swirl shifts the noise, `0..=1`; zero turns it off.
    pub curl: f32,
    /// How deep fine noise eats into the edges of the clouds, `0..=1`; zero turns it off.
    pub erosion: f32,
    /// Regions of heavier and lighter cloud. Absent is the same weather everywhere.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weather: Option<CloudWeather3D>,
    /// Edge in pixels of the block that shares one marched ray per frame: 1, 2 or 4.
    pub downscale: u32,
    /// Whether a `downscale` above one fills the other pixels from earlier frames.
    pub temporal: bool,
}

impl Default for Clouds3D {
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

impl Clouds3D {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `camera3d.clouds.invalid` when a value is out of range and
    /// `camera3d.clouds.weather.invalid` for one of the weather.
    pub fn validate(&self) -> Result<()> {
        let within = |v: f32, max: f32| v.is_finite() && (0.0..=max).contains(&v);
        let thickness = f64::from(self.top_altitude) - f64::from(self.base_altitude);
        if !self.base_altitude.is_finite()
            || !self.top_altitude.is_finite()
            || self.base_altitude.abs() > 1.0e7
            || self.top_altitude.abs() > 1.0e7
            || !(1.0..=1.0e5).contains(&thickness)
            || !within(self.density, 1.0)
            || !within(self.coverage, 1.0)
            || !self.albedo.into_iter().all(|v| within(v, 1.0))
            || !self.anisotropy.is_finite()
            || self.anisotropy.abs() > 0.99
            || !within(self.sun_intensity, 1000.0)
            || !within(self.ambient_intensity, 1000.0)
            || !within(self.noise_amount, 1.0)
            || !self.noise_scale.is_finite()
            || !(1.0..=1.0e6).contains(&self.noise_scale)
            || !(1..=MAX_CLOUD_OCTAVES).contains(&self.noise_octaves)
            || !self
                .wind
                .into_iter()
                .all(|v| v.is_finite() && v.abs() <= 200.0)
            || !self.max_distance.is_finite()
            || !(1.0..=1.0e6).contains(&self.max_distance)
            || !within(self.fade_distance, 1.0e7)
            || !(1..=MAX_CLOUD_PRIMARY_STEPS).contains(&self.primary_steps)
            || !(1..=MAX_CLOUD_LIGHT_STEPS).contains(&self.light_steps)
            || !self.light_distance.is_finite()
            || !(1.0..=1.0e5).contains(&self.light_distance)
            || !(self.planet_radius == 0.0 || (1.0e3..=1.0e8).contains(&self.planet_radius))
            || !within(self.shadow_strength, 1.0)
            || !(100.0..=1.0e5).contains(&self.shadow_distance)
            || !within(self.curl, 1.0)
            || !within(self.erosion, 1.0)
            || !CLOUD_DOWNSCALES.contains(&self.downscale)
        {
            return Err(Error::new(
                "camera3d.clouds.invalid",
                "Clouds need altitudes within 1e7 m with the top 1..1e5 m above the base, density 0..1 per metre, coverage 0..1, albedo 0..1, anisotropy within +-0.99, sun and ambient intensity 0..1000, noise amount 0..1, noise scale 1..1e6 m, noise octaves 1..4, wind within 200 m/s per axis, max distance 1..1e6 m, fade distance 0..1e7 m, primary steps 1..96, light steps 1..12, light distance 1..1e5 m, planet radius 0 or 1e3..1e8 m, shadow strength 0..1, shadow distance 100..1e5 m, curl and erosion 0..1 and downscale 1, 2 or 4, all finite",
            ));
        }
        self.weather.map_or(Ok(()), |weather| weather.validate())
    }
}

impl Fog3D {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `camera3d.fog.invalid` when a value is out of range.
    pub fn validate(&self) -> Result<()> {
        let within = |v: f32, max: f32| v.is_finite() && (0.0..=max).contains(&v);
        if !within(self.density, 10.0)
            || !within(self.height_falloff, 1.0)
            || !self.base_height.is_finite()
            || self.base_height.abs() > 1.0e7
            || !self.albedo.into_iter().all(|v| within(v, 1.0))
            || !self.anisotropy.is_finite()
            || self.anisotropy.abs() > 0.99
            || !within(self.sun_intensity, 1000.0)
            || !within(self.ambient_intensity, 1000.0)
            || !within(self.sky_distance, 1.0e6)
            || !within(self.noise_amount, 1.0)
            || !self.noise_scale.is_finite()
            || !(0.5..=1.0e5).contains(&self.noise_scale)
            || !self.noise_distance.is_finite()
            || !(1.0..=1.0e5).contains(&self.noise_distance)
            || !(1..=MAX_FOG_NOISE_STEPS).contains(&self.noise_steps)
            || !self
                .wind
                .into_iter()
                .all(|v| v.is_finite() && v.abs() <= 200.0)
        {
            return Err(Error::new(
                "camera3d.fog.invalid",
                "Fog needs density 0..10 per metre, height falloff 0..1 per metre, base height within 1e7 m, albedo 0..1, anisotropy within +-0.99, sun and ambient intensity 0..1000, sky distance 0..1e6 m, noise amount 0..1, noise scale 0.5..1e5 m, noise distance 1..1e5 m, noise steps 1..64 and wind within 200 m/s per axis, all finite",
            ));
        }
        Ok(())
    }
}

impl Atmosphere3D {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `camera3d.atmosphere.invalid` when a value is out of range.
    pub fn validate(&self) -> Result<()> {
        let coefficient = |v: f32| v.is_finite() && (0.0..=1.0e-2).contains(&v);
        let height = |v: f32| v.is_finite() && (1.0..=1.0e6).contains(&v);
        let thickness = f64::from(self.atmosphere_radius) - f64::from(self.planet_radius);
        if !self.planet_radius.is_finite()
            || !(1.0e3..=1.0e8).contains(&self.planet_radius)
            || !self.atmosphere_radius.is_finite()
            || !(100.0..=1.0e7).contains(&thickness)
            || !self.rayleigh_scattering.into_iter().all(coefficient)
            || !coefficient(self.mie_scattering)
            || !coefficient(self.mie_absorption)
            || !self.ozone_absorption.into_iter().all(coefficient)
            || !height(self.rayleigh_scale_height)
            || !height(self.mie_scale_height)
            || !self.mie_anisotropy.is_finite()
            || self.mie_anisotropy.abs() > 0.99
            || !self.ozone_center_height.is_finite()
            || !(0.0..=1.0e7).contains(&self.ozone_center_height)
            || !self.ozone_width.is_finite()
            || !(1.0..=1.0e7).contains(&self.ozone_width)
            || !self
                .ground_albedo
                .into_iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(&v))
            || !self.sun_angular_diameter.is_finite()
            || !(0.0..=0.5).contains(&self.sun_angular_diameter)
            || !self.intensity.is_finite()
            || !(0.0..=1000.0).contains(&self.intensity)
            || !self.aerial_perspective_scale.is_finite()
            || !(0.0..=1000.0).contains(&self.aerial_perspective_scale)
        {
            return Err(Error::new(
                "camera3d.atmosphere.invalid",
                "Atmosphere needs planet radius 1e3..1e8 m, atmosphere radius 100 m..1e7 m above it, coefficients 0..0.01 per metre, scale heights 1..1e6 m, Mie anisotropy within +-0.99, ozone centre 0..1e7 m and width 1..1e7 m, ground albedo 0..1, sun diameter 0..0.5 rad, intensity 0..1000 and aerial perspective scale 0..1000",
            ));
        }
        Ok(())
    }
}
