//! The tonemap and exposure modes, the settings groups with their override
//! twins, and how one parameter blends.
use serde::{Deserialize, Serialize};

/// Interpolation of one authored parameter.
pub trait Blend: Clone {
    /// `self` at `t == 0`, `to` at `t == 1`.
    fn blend(&self, to: &Self, t: f32) -> Self;
}

impl Blend for f32 {
    fn blend(&self, to: &Self, t: f32) -> Self {
        self + (to - self) * t
    }
}

impl<const N: usize> Blend for [f32; N] {
    fn blend(&self, to: &Self, t: f32) -> Self {
        let mut out = *self;
        for (o, (a, b)) in out.iter_mut().zip(self.iter().zip(to)) {
            *o = a + (b - a) * t;
        }
        out
    }
}

macro_rules! switch_blend {
    ($($t:ty),*) => {$(
        impl Blend for $t {
            fn blend(&self, to: &Self, t: f32) -> Self {
                if t >= 0.5 { to.clone() } else { self.clone() }
            }
        }
    )*};
}
switch_blend!(bool, Option<String>);

/// The display transform.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TonemapMode {
    /// Linear clamp: the default appearance.
    #[default]
    None,
    /// ACES filmic tone mapping.
    Aces,
    /// AgX tone mapping.
    Agx,
    /// AgX with the punchy look.
    AgxPunchy,
    /// Neutral tone mapping.
    Neutral,
}

/// How the scene is scaled before grading and tonemapping.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExposureMode {
    /// Only `Camera3D.lighting.exposure` applies.
    #[default]
    Off,
    /// A fixed exposure.
    Manual,
    /// Automatic exposure.
    Auto,
}
switch_blend!(TonemapMode, ExposureMode);

/// Defines a settings group and its all-optional override twin.
macro_rules! post_group {
    ($(#[$meta:meta])* $name:ident / $over:ident {
        $( $(#[$fmeta:meta])* $field:ident : $ty:ty = $default:expr ),* $(,)?
    }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name { $( $(#[$fmeta])* pub $field: $ty, )* }

        impl Default for $name {
            fn default() -> Self { Self { $( $field: $default, )* } }
        }

        #[doc = concat!("Per-parameter overrides of [`", stringify!($name), "`]: `None` keeps the value below.")]
        #[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
        #[serde(default, deny_unknown_fields)]
        pub struct $over {
            $(
                #[doc = concat!("Override of `", stringify!($field), "`.")]
                #[serde(skip_serializing_if = "Option::is_none")]
                pub $field: Option<$ty>,
            )*
        }

        impl $over {
            /// Blend the set overrides into `base` with influence `t` (0..=1).
            pub fn apply(&self, base: &mut $name, t: f32) {
                $( if let Some(value) = &self.$field {
                    base.$field = Blend::blend(&base.$field, value, t);
                } )*
            }

            /// Whether any parameter is overridden.
            pub fn is_empty(&self) -> bool { true $( && self.$field.is_none() )* }
        }
    };
}

post_group! {
    /// Exposure controls (see docs/rendering-post.md for the precedence
    /// with `Camera3D.lighting.exposure`).
    Exposure / ExposureOverride {
        /// Whether exposure is off, manual or automatic.
        mode: ExposureMode = ExposureMode::Off,
        /// Manual: the scene is scaled by `2^-ev100`.
        ev100: f32 = 0.0,
        /// Stops added in manual and auto modes.
        compensation: f32 = 0.0,
        /// Auto: log2 luminance range of the histogram.
        min_ev: f32 = -8.0,
        /// Auto: upper end of the histogram log2 luminance range.
        max_ev: f32 = 6.0,
        /// Auto: the histogram mass between these fractions is averaged.
        low_percentile: f32 = 0.1,
        /// Auto: upper histogram fraction.
        high_percentile: f32 = 0.9,
        /// Auto: adaptation rates (1/s) when the scene gets darker / brighter.
        speed_up: f32 = 3.0,
        /// Auto: adaptation rate (1/s) when the scene gets brighter.
        speed_down: f32 = 1.0,
    }
}

post_group! {
    /// Bloom settings.
    Bloom / BloomOverride {
        /// Whether bloom is applied.
        enabled: bool = false,
        /// Luminance from which pixels bloom.
        threshold: f32 = 1.0,
        /// Softness of the threshold.
        knee: f32 = 0.5,
        /// Bloom strength.
        intensity: f32 = 0.3,
        /// How far the bloom spreads.
        scatter: f32 = 0.7,
        /// Bloom color.
        tint: [f32; 3] = [1.0; 3],
    }
}

post_group! {
    /// Color grading settings.
    Grading / GradingOverride {
        /// Whether color grading is applied.
        enabled: bool = false,
        /// White balance temperature shift.
        temperature: f32 = 0.0,
        /// White balance tint shift.
        tint: f32 = 0.0,
        /// Exposure offset in stops.
        exposure_offset: f32 = 0.0,
        /// Contrast.
        contrast: f32 = 1.0,
        /// Saturation.
        saturation: f32 = 1.0,
        /// Lift per channel.
        lift: [f32; 3] = [0.0; 3],
        /// Gamma per channel.
        gamma: [f32; 3] = [1.0; 3],
        /// Gain per channel.
        gain: [f32; 3] = [1.0; 3],
        /// Hue rotation in degrees.
        hue_shift_degrees: f32 = 0.0,
        /// Asset id of a `.cube` 3D LUT (kind `lut`).
        lut: Option<String> = None,
        /// Blend of the LUT.
        lut_intensity: f32 = 1.0,
    }
}

post_group! {
    /// Vignette settings.
    Vignette / VignetteOverride {
        /// Whether the vignette is applied.
        enabled: bool = false,
        /// Darkening strength.
        intensity: f32 = 0.4,
        /// Softness of the falloff.
        smoothness: f32 = 0.5,
        /// Centre in screen fractions.
        center: [f32; 2] = [0.5, 0.5],
        /// Vignette color.
        color: [f32; 3] = [0.0; 3],
    }
}

post_group! {
    /// Film grain settings.
    Grain / GrainOverride {
        /// Whether film grain is applied.
        enabled: bool = false,
        /// Grain strength.
        intensity: f32 = 0.1,
        /// How grain follows luminance.
        response: f32 = 0.8,
    }
}
