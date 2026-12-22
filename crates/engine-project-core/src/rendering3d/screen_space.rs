//! Optional screen-space camera effects: SSR, spatial AA, depth of field and
//! motion blur.
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

/// Render feature name of depth of field.
pub const DEPTH_OF_FIELD_FEATURE: &str = "effects.dof";
/// Render feature name of motion blur.
pub const MOTION_BLUR_FEATURE: &str = "effects.motion_blur";
/// Render feature name of spatial anti-aliasing.
pub const SPATIAL_AA_FEATURE: &str = "effects.spatial_aa";
/// The built-in screen-space reflection feature of the render pipeline.
pub const SSR_FEATURE: &str = "engine.ssr";

/// Most trace steps of [`ScreenSpaceReflections3D::max_steps`].
pub const MAX_SSR_STEPS: u32 = 256;

/// Optional screen-space reflections for one camera. Absent means disabled.
/// An enabled `engine.rt.reflections` for the same camera replaces them, unless
/// the host has no ray-tracing device (then these run).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ScreenSpaceReflections3D {
    /// Samples along each projected ray, `1..=256`.
    pub max_steps: u32,
    /// Longest ray in view-space units, `(0, 10000]`.
    pub max_distance: f32,
    /// Depth thickness a ray may sit behind a surface and still hit it,
    /// in view-space units, `(0, 100]`.
    pub thickness: f32,
    /// Perceptual roughness above which a surface is not reflected, `(0, 1]`.
    pub roughness_cutoff: f32,
    /// Screen-edge fade width of the hit position as a screen fraction, `[0, 0.5]`.
    pub edge_fade: f32,
    /// Multiplier of the traced radiance, `[0, 4]`; zero skips the pass.
    pub intensity: f32,
}

impl Default for ScreenSpaceReflections3D {
    fn default() -> Self {
        Self {
            max_steps: 64,
            max_distance: 30.0,
            thickness: 0.5,
            roughness_cutoff: 0.4,
            edge_fade: 0.1,
            intensity: 1.0,
        }
    }
}

impl ScreenSpaceReflections3D {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `camera3d.screen_space_reflections.invalid` when a value is out of range.
    pub fn validate(&self) -> Result<()> {
        if !(1..=MAX_SSR_STEPS).contains(&self.max_steps)
            || !self.max_distance.is_finite()
            || self.max_distance <= 0.0
            || self.max_distance > 10_000.0
            || !self.thickness.is_finite()
            || self.thickness <= 0.0
            || self.thickness > 100.0
            || !self.roughness_cutoff.is_finite()
            || self.roughness_cutoff <= 0.0
            || self.roughness_cutoff > 1.0
            || !self.edge_fade.is_finite()
            || !(0.0..=0.5).contains(&self.edge_fade)
            || !self.intensity.is_finite()
            || !(0.0..=4.0).contains(&self.intensity)
        {
            return Err(Error::new(
                "camera3d.screen_space_reflections.invalid",
                "Screen-space reflections need max_steps in 1..=256, max_distance in (0, 10000], thickness in (0, 100], roughness_cutoff in (0, 1], edge_fade in 0..=0.5 and intensity in 0..=4, all finite",
            ));
        }
        Ok(())
    }
}

/// Optional edge-directed spatial AA for one camera. Absent means disabled.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SpatialAa3D {
    /// Contrast above which a pixel is treated as an edge.
    pub edge_threshold: f32,
    /// Blend strength.
    pub strength: f32,
}

impl Default for SpatialAa3D {
    fn default() -> Self {
        Self {
            edge_threshold: 0.12,
            strength: 0.75,
        }
    }
}

impl SpatialAa3D {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `camera3d.spatial_aa.invalid` when a value is out of range.
    pub fn validate(&self) -> Result<()> {
        if !self.edge_threshold.is_finite()
            || !(0.0..=1.0).contains(&self.edge_threshold)
            || !self.strength.is_finite()
            || !(0.0..=1.0).contains(&self.strength)
        {
            return Err(Error::new(
                "camera3d.spatial_aa.invalid",
                "Spatial AA needs finite edge_threshold and strength in 0..=1",
            ));
        }
        Ok(())
    }
}

/// Optional view-space focus and bounded screen-space blur for one camera.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct DepthOfField3D {
    /// Distance in focus.
    pub focus_distance: f32,
    /// Depth range around the focus distance that stays sharp.
    pub focus_range: f32,
    /// Largest blur radius in pixels.
    pub max_radius_pixels: f32,
    /// Depth tolerance at edges.
    pub edge_tolerance: f32,
}

impl Default for DepthOfField3D {
    fn default() -> Self {
        Self {
            focus_distance: 5.0,
            focus_range: 3.0,
            max_radius_pixels: 8.0,
            edge_tolerance: 0.5,
        }
    }
}

impl DepthOfField3D {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `camera3d.depth_of_field.invalid` when a value is out of range.
    pub fn validate(&self) -> Result<()> {
        if !self.focus_distance.is_finite()
            || self.focus_distance <= 0.0
            || !self.focus_range.is_finite()
            || self.focus_range <= 0.0
            || !self.max_radius_pixels.is_finite()
            || !(0.0..=24.0).contains(&self.max_radius_pixels)
            || !self.edge_tolerance.is_finite()
            || self.edge_tolerance < 0.0
        {
            return Err(Error::new(
                "camera3d.depth_of_field.invalid",
                "Depth of field needs positive finite focus distance/range, radius in 0..24 pixels and finite nonnegative edge tolerance",
            ));
        }
        Ok(())
    }
}

/// Optional shutter blur along current-to-previous motion for one camera.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct MotionBlur3D {
    /// Shutter length scale.
    pub shutter_scale: f32,
    /// Largest blur radius in pixels.
    pub max_radius_pixels: f32,
    /// Depth tolerance at edges.
    pub edge_tolerance: f32,
}

impl Default for MotionBlur3D {
    fn default() -> Self {
        Self {
            shutter_scale: 0.5,
            max_radius_pixels: 16.0,
            edge_tolerance: 0.5,
        }
    }
}

impl MotionBlur3D {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `camera3d.motion_blur.invalid` when a value is out of range.
    pub fn validate(&self) -> Result<()> {
        if !self.shutter_scale.is_finite()
            || !(0.0..=2.0).contains(&self.shutter_scale)
            || !self.max_radius_pixels.is_finite()
            || !(0.0..=24.0).contains(&self.max_radius_pixels)
            || !self.edge_tolerance.is_finite()
            || self.edge_tolerance < 0.0
        {
            return Err(Error::new(
                "camera3d.motion_blur.invalid",
                "Motion blur needs finite shutter scale in 0..2, radius in 0..24 pixels and finite nonnegative edge tolerance",
            ));
        }
        Ok(())
    }
}
