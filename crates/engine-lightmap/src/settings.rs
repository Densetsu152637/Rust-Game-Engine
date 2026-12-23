//! Quality and layout of a bake.
use crate::error::{LightmapError, Result};
use std::fmt::Display;
use std::ops::RangeInclusive;

/// Settings that change the result. The tools hash every field to detect a stale bake.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeSettings {
    /// Texel density before the multiplier of a receiver; 0.01..=256, default 8.
    pub texels_per_metre: f32,
    /// Paths per texel; even, 2..=16384, default 256.
    pub samples: u32,
    /// Most diffuse reflections between a source and the receiver; 1..=16, default 4.
    pub bounces: u32,
    /// Largest edge of a map in texels; 64..=2048, default 1024.
    pub max_edge: u32,
    /// Texels kept free and filled around each region; 1..=16, default 2.
    pub padding: u32,
    /// Whether the sky is part of the maps.
    pub sky: SkyMode,
    /// Varies the noise; default 0.
    pub seed: u64,
    /// Whether the denoiser runs; default true. It smooths what looks like noise within each
    /// surface, and stops at walls, creases and other edges of the light.
    pub denoise: bool,
    /// Whether seams between charts are fitted; default false. While the baker has no
    /// seam fit, a bake with it on fails with [`LightmapError::Unsupported`].
    pub seams: bool,
}

/// Where the diffuse light of the sky comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SkyMode {
    /// From the maps, with occlusion and bounces.
    #[default]
    Baked,
    /// From the renderer, for scenes whose sky changes; the maps leave it out.
    Realtime,
}

/// Named settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BakePreset {
    /// Quick look: 2 texels per metre, 64 samples and 2 bounces, denoised.
    Draft,
    /// The default settings: 8 texels per metre, 256 samples and 4 bounces, denoised.
    Final,
}

impl BakeSettings {
    /// The settings of `preset`.
    #[must_use]
    pub fn preset(preset: BakePreset) -> Self {
        let (texels_per_metre, samples, bounces) = match preset {
            BakePreset::Draft => (2.0, 64, 2),
            BakePreset::Final => (8.0, 256, 4),
        };
        Self {
            texels_per_metre,
            samples,
            bounces,
            max_edge: 1024,
            padding: 2,
            sky: SkyMode::Baked,
            seed: 0,
            denoise: true,
            seams: false,
        }
    }

    /// Checks that every number is in its range. It accepts `seams` even while a bake does not
    /// support it.
    ///
    /// # Errors
    /// Returns [`LightmapError::Setting`] for the first number out of range, or for an odd
    /// `samples`.
    pub fn validate(&self) -> Result<()> {
        in_range("texels_per_metre", self.texels_per_metre, 0.01..=256.0)?;
        in_range("samples", self.samples, 2..=16_384)?;
        if !self.samples.is_multiple_of(2) {
            // The noise estimate compares two halves of equal size.
            return Err(LightmapError::Setting {
                name: "samples",
                message: format!("{} is odd", self.samples),
            });
        }
        in_range("bounces", self.bounces, 1..=16)?;
        in_range("max_edge", self.max_edge, 64..=2048)?;
        in_range("padding", self.padding, 1..=16)
    }
}

impl Default for BakeSettings {
    /// [`BakePreset::Final`].
    fn default() -> Self {
        Self::preset(BakePreset::Final)
    }
}

/// Rejects a value outside `range`, NaN included.
fn in_range<T: PartialOrd + Display>(
    name: &'static str,
    value: T,
    range: RangeInclusive<T>,
) -> Result<()> {
    if range.contains(&value) {
        return Ok(());
    }
    Err(LightmapError::Setting {
        name,
        message: format!("{value} is outside {}..={}", range.start(), range.end()),
    })
}
