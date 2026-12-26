//! Authored weather on the active camera. Sampling uses the simulation clock.
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

/// Built-in combinations of sky, visibility and airborne particles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeatherPreset {
    /// Clear atmosphere.
    #[default]
    Clear,
    /// Broken cloud layer.
    Cloudy,
    /// Continuous cloud layer.
    Overcast,
    /// Dense, slowly thinning air.
    Fog,
    /// Mist confined to low altitudes.
    GroundMist,
    /// Wind-driven rain.
    Rain,
    /// Heavy rain, lightning and thunder.
    Thunderstorm,
    /// Drifting flakes.
    Snow,
    /// Fast ice pellets.
    Hail,
    /// Warm absorbing haze and airborne grit.
    Sandstorm,
}

/// Rendering cost of a weather layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeatherQuality {
    /// Quarter-resolution clouds, twelve primary steps and two light steps.
    #[default]
    Low,
    /// Half-resolution clouds, 32 primary steps and four light steps.
    High,
}

/// Scene-clock weather. Omitting the camera field leaves authored lighting untouched.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Weather3D {
    /// Target weather.
    pub preset: WeatherPreset,
    /// Optional starting weather.
    pub from: Option<WeatherPreset>,
    /// When the blend starts, in elapsed runtime seconds.
    pub start_seconds: f64,
    /// Blend time, zero for a cut.
    pub transition_seconds: f64,
    /// Horizontal wind in metres per second along X and Z.
    pub wind: [f32; 2],
    /// Altitude of the layer of ground mist, in metres.
    pub ground_height: f32,
    /// Cloud and fog sampling budget.
    pub quality: WeatherQuality,
    /// Maximum number of precipitation or dust particles.
    pub particles: u32,
    /// Seed for cloud noise and local particle positions.
    pub seed: u32,
    /// Suppress nearby rain, snow, hail and grit while under cover.
    pub sheltered: bool,
    /// Visual strike intensity. Zero disables flashes independently of sound.
    pub lightning: f32,
    /// Thunder gain. Zero mutes thunder independently of flashes.
    pub thunder: f32,
    /// Distance from the strike in metres, used for sound propagation.
    pub strike_distance: f32,
}

impl Default for Weather3D {
    fn default() -> Self {
        Self {
            preset: WeatherPreset::Clear,
            from: None,
            start_seconds: 0.0,
            transition_seconds: 0.0,
            wind: [2.0, 0.5],
            ground_height: 0.0,
            quality: WeatherQuality::Low,
            particles: 1024,
            seed: 1,
            sheltered: false,
            lightning: 0.5,
            thunder: 0.6,
            strike_distance: 343.0,
        }
    }
}

impl Weather3D {
    /// Check every authored range before simulation or extraction.
    ///
    /// # Errors
    /// Returns `camera3d.weather.invalid` for nonfinite or out-of-range controls.
    pub fn validate(self) -> Result<()> {
        if !(0.0..=86_400.0).contains(&self.start_seconds)
            || !(0.0..=86_400.0).contains(&self.transition_seconds)
            || !self.wind.into_iter().all(|x| (-100.0..=100.0).contains(&x))
            || !(-1.0e6..=1.0e6).contains(&self.ground_height)
            || self.particles > 8192
            || !(0.0..=1.0).contains(&self.lightning)
            || !(0.0..=1.0).contains(&self.thunder)
            || !(10.0..=2000.0).contains(&self.strike_distance)
        {
            return Err(Error::new(
                "camera3d.weather.invalid",
                "Weather needs times in 0..86400 s, wind within 100 m/s, ground within 1000000 m, at most 8192 particles, lightning and thunder in 0..1 and strike distance in 10..2000 m",
            ));
        }
        Ok(())
    }

    /// Smooth target weight at a finite runtime time in seconds.
    pub fn blend(self, seconds: f64) -> f32 {
        if self.from.is_none() {
            return 1.0;
        }
        if seconds < self.start_seconds {
            return 0.0;
        }
        if self.transition_seconds == 0.0 {
            return 1.0;
        }
        let t = ((seconds - self.start_seconds) / self.transition_seconds).clamp(0.0, 1.0);
        (t * t * (3.0 - 2.0 * t)) as f32
    }

    /// Thunderstorm weight at a finite runtime time in seconds.
    pub fn storm(self, seconds: f64) -> f32 {
        let target = self.blend(seconds);
        let weight = |preset| {
            if preset == WeatherPreset::Thunderstorm {
                1.0
            } else {
                0.0
            }
        };
        weight(self.from.unwrap_or(self.preset)) * (1.0 - target) + weight(self.preset) * target
    }
}
