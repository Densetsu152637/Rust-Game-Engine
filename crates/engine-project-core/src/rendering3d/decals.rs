//! World-space projected decals of a camera.
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

/// The built-in projected-decal feature of the render pipeline.
pub const DECALS_FEATURE: &str = "engine.decals";

/// Most authored decals per camera (the renderer draws at most this many).
pub const MAX_DECALS_3D: usize = 64;

/// Roughness of an authored decal that names none.
const DEFAULT_ROUGHNESS: f32 = 0.5;

// Serde passes the field by reference. Responses that are off stay out of saved
// files, so projects without them keep their text.
fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

fn is_default_roughness(value: &f32) -> bool {
    value.to_bits() == DEFAULT_ROUGHNESS.to_bits()
}

/// How an authored decal's albedo combines with the lit scene colour.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DecalBlend3D {
    /// `lit * lerp(1, albedo, opacity)`: stains, grime, tint.
    #[default]
    Multiply,
    /// `lerp(lit, albedo * luma(lit), opacity)`: paint that keeps the lit
    /// brightness and replaces the hue.
    Paint,
}

/// One oriented-box decal in world space, listed on [`Camera3D::decals`](crate::rendering3d::Camera3D::decals).
/// The decal faces its local +Z axis and projects toward -Z onto the scene
/// depth inside the box `position +- rotation * half_extents`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Decal3D {
    /// World position of the box centre.
    pub position: [f32; 3],
    /// Orientation quaternion `[x, y, z, w]`, finite and nonzero.
    pub rotation: [f32; 4],
    /// Half size along local X, Y and Z, each in `(0, 100000]`.
    pub half_extents: [f32; 3],
    /// Linear albedo, each channel `0..=1`.
    pub albedo: [f32; 3],
    /// Opacity, `0..=1`.
    pub opacity: f32,
    /// How the decal blends.
    pub blend: DecalBlend3D,
    /// Added radiance (HDR scene units), each channel `0..=1000`; not scaled
    /// by `opacity`, so an `opacity` of zero is an emissive-only decal.
    pub emissive: [f32; 3],
    /// How far the decal flattens the normal map of the surface to its
    /// geometric normal, `0..=1`; not scaled by `opacity`.
    #[serde(skip_serializing_if = "is_zero")]
    pub normal_opacity: f32,
    /// Perceptual roughness of the decal, `0..=1`.
    #[serde(skip_serializing_if = "is_default_roughness")]
    pub roughness: f32,
    /// How far `roughness` replaces the roughness of the surface, `0..=1`; not
    /// scaled by `opacity`.
    #[serde(skip_serializing_if = "is_zero")]
    pub roughness_opacity: f32,
    /// Largest angle in radians between the surface normal and the decal
    /// axis that still receives the decal, `(0, pi/2]`.
    pub max_angle: f32,
    /// Fade width in radians below `max_angle`, `0..=max_angle`.
    pub angle_fade: f32,
    /// Fade width as a fraction of the half extent at each box face, `0..=1`.
    pub edge_fade: f32,
}

impl Default for Decal3D {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            half_extents: [0.5; 3],
            albedo: [1.0; 3],
            opacity: 1.0,
            blend: DecalBlend3D::Multiply,
            emissive: [0.0; 3],
            normal_opacity: 0.0,
            roughness: DEFAULT_ROUGHNESS,
            roughness_opacity: 0.0,
            max_angle: 70f32.to_radians(),
            angle_fade: 15f32.to_radians(),
            edge_fade: 0.1,
        }
    }
}

impl Decal3D {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `camera3d.decals.invalid` when a value is invalid.
    pub fn validate(&self) -> Result<()> {
        let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
        let in_range = |v: f32, low: f32, high: f32| v.is_finite() && (low..=high).contains(&v);
        let rotation_length_squared: f32 = self.rotation.iter().map(|v| v * v).sum();
        if !finite(&self.position)
            || self.position.iter().any(|v| v.abs() > 100_000.0)
            || !finite(&self.rotation)
            || !rotation_length_squared.is_finite()
            || rotation_length_squared <= 1e-12
            || !finite(&self.half_extents)
            || self
                .half_extents
                .iter()
                .any(|v| *v <= 0.0 || *v > 100_000.0)
            || self.albedo.iter().any(|v| !in_range(*v, 0.0, 1.0))
            || !in_range(self.opacity, 0.0, 1.0)
            || self.emissive.iter().any(|v| !in_range(*v, 0.0, 1000.0))
            || !in_range(self.normal_opacity, 0.0, 1.0)
            || !in_range(self.roughness, 0.0, 1.0)
            || !in_range(self.roughness_opacity, 0.0, 1.0)
            || !self.max_angle.is_finite()
            || self.max_angle <= 0.0
            || self.max_angle > std::f32::consts::FRAC_PI_2
            || !in_range(self.angle_fade, 0.0, self.max_angle)
            || !in_range(self.edge_fade, 0.0, 1.0)
        {
            return Err(Error::new(
                "camera3d.decals.invalid",
                "A decal needs a finite position within 100000 of the origin, a finite nonzero rotation quaternion, half_extents in (0, 100000], albedo and opacity in 0..=1, emissive in 0..=1000, normal_opacity, roughness and roughness_opacity in 0..=1, max_angle in (0, pi/2], angle_fade in 0..=max_angle and edge_fade in 0..=1",
            ));
        }
        Ok(())
    }
}
