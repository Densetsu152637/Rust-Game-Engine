//! Projected decals: oriented-box volumes projected onto scene depth.
//!
//! This module is the CPU side of `engine.decals` and
//! `engine.decals.material` (see `docs/rendering-decals.md`): the [`Decal`]
//! description, input validation, the bounded per-frame plan with its explicit
//! overflow rule, the screen rectangle each decal can touch, and the GPU uniform
//! layout. The private `gpu` module holds the colour pass, which runs in
//! [`crate::Stage::OpaqueEffects`], and `material` the normal and roughness
//! pass, which runs in [`crate::Stage::Opaque`] before the meshes.

mod gpu;
mod material;
mod pass;

use crate::error::{Error, Result, bail, ensure};
use crate::resources::GpuTexture;
use glam::{Mat4, Quat, Vec3, Vec4};
use std::sync::Arc;

pub(crate) use gpu::{DecalShared, descriptor, install};
pub(crate) use material::descriptor as material_descriptor;

/// Most decals drawn per view and frame. Decals past this many (in list
/// order) are dropped and counted in [`DecalReport::dropped_overflow`].
pub const MAX_DECALS: usize = 64;
/// Most decals one view may submit. A longer list is rejected as invalid
/// input before any other work, bounding CPU cost of validation.
pub const MAX_SUBMITTED_DECALS: usize = 1024;
/// Largest accepted half extent or centre magnitude, in world units.
pub const MAX_DECAL_EXTENT: f32 = 100_000.0;
/// Largest accepted emissive radiance per channel (scene HDR units).
pub const MAX_DECAL_EMISSIVE: f32 = 1000.0;

/// How a decal's albedo combines with the lit scene colour underneath.
///
/// The colour pass runs after lighting, so these are approximations of changing the
/// surface albedo; they cannot reconstruct the original albedo or re-light
/// the surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DecalBlend {
    /// `lit * lerp(1, albedo, a)`: stains, grime and tint. Exact for a
    /// diffuse surface whose own albedo is multiplied by `lerp(1, albedo, a)`.
    #[default]
    Multiply,
    /// `lerp(lit, albedo * luma(lit), a)`: paint that replaces the hue and
    /// keeps the lit brightness. Exact for a white diffuse surface.
    Paint,
}

impl DecalBlend {
    pub(crate) const fn code(self) -> f32 {
        match self {
            Self::Multiply => 0.0,
            Self::Paint => 1.0,
        }
    }
}

/// A texture of a decal: its colour or its normal map.
#[derive(Clone, Debug, Default)]
pub enum DecalTexture {
    /// No texture: flat colour, or the plain normal of the surface.
    #[default]
    None,
    /// Mapped over the local XY face of the box: u along +X, v along -Y. As
    /// colour, sRGB: RGB multiplies the albedo, and alpha scales every response
    /// of the decal. As a normal map, linear (see [`Decal::normal_texture`]).
    Texture(Arc<GpuTexture>),
    /// A texture was requested but could not be resolved. The decal renders
    /// as with [`DecalTexture::None`], and [`DecalReport::missing_textures`]
    /// counts it. It is never silently dropped and never an error.
    Missing,
}

impl PartialEq for DecalTexture {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) | (Self::Missing, Self::Missing) => true,
            (Self::Texture(a), Self::Texture(b)) => a.id() == b.id(),
            _ => false,
        }
    }
}

/// One oriented-box decal. The box is `center +- rotation * half_extents`;
/// the decal faces local +Z and projects toward local -Z, so a surface is
/// decorated when its normal points back toward +Z (within `max_angle`).
#[derive(Clone, Debug, PartialEq)]
pub struct Decal {
    /// World position of the box centre.
    pub center: Vec3,
    /// Orientation of the box; must be finite and nonzero (normalised on use).
    pub rotation: Quat,
    /// Half size along local X, Y and Z, each in `(0, MAX_DECAL_EXTENT]`.
    pub half_extents: Vec3,
    /// Linear albedo, each channel `0..=1`.
    pub albedo: Vec3,
    /// Opacity, `0..=1`.
    pub opacity: f32,
    /// How the albedo combines with the scene.
    pub blend: DecalBlend,
    /// Radiance added where the decal covers the surface: scaled by the
    /// texture alpha, edge fade and angle fade, but not by `opacity`. Each
    /// channel `0..=MAX_DECAL_EMISSIVE`.
    pub emissive: Vec3,
    /// The optional colour texture.
    pub texture: DecalTexture,
    /// How far the decal replaces the shading normal of the surface,
    /// `0..=1`. Scaled, like `emissive`, by the texture alpha, edge fade and
    /// angle fade, but not by `opacity`. 0 leaves the normal alone.
    pub normal_opacity: f32,
    /// The optional tangent-space normal map of the replacement, in the
    /// convention of the mesh normal map: red along +u (local +X), green along +v
    /// (local -Y), blue along the geometric normal of the surface. Without one the
    /// replacement is that geometric normal, which flattens the surface's own
    /// normal map.
    pub normal_texture: DecalTexture,
    /// Perceptual roughness of the decal, `0..=1`.
    pub roughness: f32,
    /// How far `roughness` replaces the roughness of the surface, `0..=1`,
    /// scaled like `normal_opacity`. 0 leaves the roughness alone.
    pub roughness_opacity: f32,
    /// Largest angle in radians between the surface normal and the decal
    /// axis (+Z) that still receives the decal, `(0, pi/2]`.
    pub max_angle: f32,
    /// Width in radians of the fade below `max_angle`, `0..=max_angle`
    /// (0 is a hard cut).
    pub angle_fade: f32,
    /// Fade width as a fraction of the half extent at every face of the box,
    /// `0..=1` (0 is a hard edge).
    pub edge_fade: f32,
}

impl Default for Decal {
    fn default() -> Self {
        Self {
            center: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            half_extents: Vec3::splat(0.5),
            albedo: Vec3::ONE,
            opacity: 1.0,
            blend: DecalBlend::Multiply,
            emissive: Vec3::ZERO,
            texture: DecalTexture::None,
            normal_opacity: 0.0,
            normal_texture: DecalTexture::None,
            roughness: 0.5,
            roughness_opacity: 0.0,
            max_angle: 70f32.to_radians(),
            angle_fade: 15f32.to_radians(),
            edge_fade: 0.1,
        }
    }
}

fn in_range(value: f32, low: f32, high: f32) -> bool {
    value.is_finite() && (low..=high).contains(&value)
}

impl Decal {
    /// Reject non-finite transforms, zero or negative extents, and values
    /// outside their documented ranges. Pure; does not touch the GPU.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a value that is not finite or out of range.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.center.is_finite() && self.center.abs().max_element() <= MAX_DECAL_EXTENT,
            "decal center must be finite and within {MAX_DECAL_EXTENT} of the origin"
        );
        ensure!(
            self.rotation.is_finite() && self.rotation.length_squared() > 1e-12,
            "decal rotation must be a finite nonzero quaternion"
        );
        ensure!(
            self.half_extents.is_finite()
                && self.half_extents.min_element() > 0.0
                && self.half_extents.max_element() <= MAX_DECAL_EXTENT,
            "decal half extents must be finite, greater than zero and at most {MAX_DECAL_EXTENT}"
        );
        ensure!(
            self.albedo.is_finite()
                && self.albedo.min_element() >= 0.0
                && self.albedo.max_element() <= 1.0,
            "decal albedo channels must be finite in 0..=1"
        );
        ensure!(
            in_range(self.opacity, 0.0, 1.0),
            "decal opacity must be finite in 0..=1"
        );
        ensure!(
            self.emissive.is_finite()
                && self.emissive.min_element() >= 0.0
                && self.emissive.max_element() <= MAX_DECAL_EMISSIVE,
            "decal emissive channels must be finite in 0..={MAX_DECAL_EMISSIVE}"
        );
        ensure!(
            in_range(self.normal_opacity, 0.0, 1.0),
            "decal normal_opacity must be finite in 0..=1"
        );
        ensure!(
            in_range(self.roughness, 0.0, 1.0),
            "decal roughness must be finite in 0..=1"
        );
        ensure!(
            in_range(self.roughness_opacity, 0.0, 1.0),
            "decal roughness_opacity must be finite in 0..=1"
        );
        ensure!(
            self.max_angle.is_finite()
                && self.max_angle > 0.0
                && self.max_angle <= std::f32::consts::FRAC_PI_2,
            "decal max_angle must be finite in (0, pi/2]"
        );
        ensure!(
            in_range(self.angle_fade, 0.0, self.max_angle),
            "decal angle_fade must be finite in 0..=max_angle"
        );
        ensure!(
            in_range(self.edge_fade, 0.0, 1.0),
            "decal edge_fade must be finite in 0..=1"
        );
        Ok(())
    }

    /// Whether the decal changes the normal or the roughness of the surface
    /// below it, which `engine.decals.material` applies.
    pub fn changes_material(&self) -> bool {
        self.normal_opacity > 0.0 || self.roughness_opacity > 0.0
    }

    /// Whether the decal can change the lit colour, which `engine.decals` applies.
    fn changes_color(&self) -> bool {
        self.opacity > 0.0 || self.emissive.max_element() > 0.0
    }

    /// World-from-unit-box: maps the cube `[-1, 1]^3` onto the decal volume.
    pub fn world_from_box(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            self.half_extents,
            self.rotation.normalize(),
            self.center,
        )
    }

    /// World-space unit projection axis: the decal's local +Z, the direction
    /// a receiving surface's normal should face.
    pub fn axis(&self) -> Vec3 {
        self.rotation.normalize() * Vec3::Z
    }
}

/// What the decals of one view did in its last frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecalReport {
    /// Decals the view submitted.
    pub submitted: usize,
    /// Decals inside the budget and on screen that have a colour, normal or
    /// roughness response.
    pub drawn: usize,
    /// Decals whose volume lies entirely outside the view, or that change
    /// nothing (zero opacity, emissive, normal opacity and roughness opacity).
    pub culled: usize,
    /// Decals past [`MAX_DECALS`] that were dropped.
    pub dropped_overflow: usize,
    /// Decals (within the budget) with a missing colour texture or normal map.
    pub missing_textures: usize,
}

/// A pixel rectangle `x0..x1`, `y0..y1` (top-left origin) in render pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect {
    /// First column.
    pub x0: u32,
    /// First row.
    pub y0: u32,
    /// Column past the last.
    pub x1: u32,
    /// Row past the last.
    pub y1: u32,
}

impl PixelRect {
    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.x1 - self.x0
    }
    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.y1 - self.y0
    }
}

/// The render-pixel rectangle a decal volume can cover, or `None` when the
/// volume is entirely off screen or behind the camera. When the box straddles
/// the camera plane the whole target is returned (conservative).
pub fn screen_rect(
    world_from_box: Mat4,
    clip_from_world: Mat4,
    render_size: [u32; 2],
) -> Option<PixelRect> {
    const EPS: f32 = 1e-5;
    let clip_from_box = clip_from_world * world_from_box;
    let mut behind = 0;
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for corner in 0..8u32 {
        let local = Vec3::new(
            if corner & 1 == 0 { -1.0 } else { 1.0 },
            if corner & 2 == 0 { -1.0 } else { 1.0 },
            if corner & 4 == 0 { -1.0 } else { 1.0 },
        );
        let clip: Vec4 = clip_from_box * local.extend(1.0);
        if clip.w <= EPS {
            behind += 1;
            continue;
        }
        let ndc = [clip.x / clip.w, clip.y / clip.w];
        for axis in 0..2 {
            min[axis] = min[axis].min(ndc[axis]);
            max[axis] = max[axis].max(ndc[axis]);
        }
    }
    let full = PixelRect {
        x0: 0,
        y0: 0,
        x1: render_size[0],
        y1: render_size[1],
    };
    if behind == 8 {
        return None;
    }
    if behind > 0 || !min.iter().chain(&max).all(|v| v.is_finite()) {
        return Some(full);
    }
    let (w, h) = (render_size[0] as f32, render_size[1] as f32);
    // One pixel of padding absorbs rounding and sub-pixel jitter.
    let x0 = ((min[0] * 0.5 + 0.5) * w - 1.0).floor().max(0.0);
    let x1 = ((max[0] * 0.5 + 0.5) * w + 1.0).ceil().min(w);
    let y0 = ((0.5 - max[1] * 0.5) * h - 1.0).floor().max(0.0);
    let y1 = ((0.5 - min[1] * 0.5) * h + 1.0).ceil().min(h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(PixelRect {
        x0: x0 as u32,
        y0: y0 as u32,
        x1: x1 as u32,
        y1: y1 as u32,
    })
}

/// The per-decal GPU uniform (`DecalParams` in `decals.wgsl`, 224 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct DecalUniform {
    /// Inverse of the jittered view-projection.
    pub world_from_clip: [[f32; 4]; 4],
    /// Box-local coordinates: the decal volume is `[-1, 1]^3` there.
    pub box_from_world: [[f32; 4]; 4],
    /// xyz world projection axis.
    pub axis: [f32; 4],
    /// rgb albedo, a opacity.
    pub albedo_opacity: [f32; 4],
    /// rgb emissive, w blend code.
    pub emissive_blend: [f32; 4],
    /// x edge fade, y cos(max_angle), z cos(max_angle - angle_fade),
    /// w 1 when a texture is bound.
    pub params: [f32; 4],
    /// xy render size, zw reciprocals.
    pub size: [f32; 4],
    /// x normal opacity, y 1 when a normal map is bound, z roughness,
    /// w roughness opacity.
    pub material: [f32; 4],
}

/// Byte size of [`DecalUniform`].
pub const DECAL_UNIFORM_BYTES: u64 = std::mem::size_of::<DecalUniform>() as u64;

impl DecalUniform {
    /// The uniform of `decal` seen through `world_from_clip` at `render_size`.
    pub fn new(decal: &Decal, world_from_clip: Mat4, render_size: [u32; 2]) -> Self {
        let size = [render_size[0] as f32, render_size[1] as f32];
        let bound = |texture: &DecalTexture| match texture {
            DecalTexture::Texture(_) => 1.0,
            DecalTexture::None | DecalTexture::Missing => 0.0,
        };
        Self {
            world_from_clip: world_from_clip.to_cols_array_2d(),
            box_from_world: decal.world_from_box().inverse().to_cols_array_2d(),
            axis: decal.axis().extend(0.0).to_array(),
            albedo_opacity: decal.albedo.extend(decal.opacity).to_array(),
            emissive_blend: decal.emissive.extend(decal.blend.code()).to_array(),
            params: [
                decal.edge_fade,
                decal.max_angle.cos().max(0.0),
                (decal.max_angle - decal.angle_fade).cos().max(0.0),
                bound(&decal.texture),
            ],
            size: [size[0], size[1], 1.0 / size[0], 1.0 / size[1]],
            material: [
                decal.normal_opacity,
                bound(&decal.normal_texture),
                decal.roughness,
                decal.roughness_opacity,
            ],
        }
    }
}

/// One decal chosen for drawing.
#[derive(Clone, Debug)]
pub(crate) struct PlannedDecal {
    /// Index into the submitted list.
    pub index: usize,
    /// The pixels the decal can touch.
    pub rect: PixelRect,
    /// The decal has an albedo or emissive response (`engine.decals`).
    pub color: bool,
    /// The decal has a normal or roughness response (`engine.decals.material`).
    pub material: bool,
    /// Its GPU uniform.
    pub uniform: DecalUniform,
}

/// The validated, bounded draw list of one view and frame.
#[derive(Clone, Debug)]
pub(crate) struct DecalPlan {
    /// The decals to draw, in order.
    pub items: Vec<PlannedDecal>,
    /// What the plan accepted and dropped.
    pub report: DecalReport,
}

/// Validate `decals` and choose what to draw, in list order (later decals
/// draw on top). Invalid input is an error naming the decal; a list longer
/// than [`MAX_SUBMITTED_DECALS`] is an error; a valid list longer than
/// [`MAX_DECALS`] keeps its first [`MAX_DECALS`] entries and counts the rest.
pub(crate) fn plan(
    decals: &[Decal],
    clip_from_world: Mat4,
    world_from_clip: Mat4,
    render_size: [u32; 2],
) -> Result<DecalPlan> {
    if decals.len() > MAX_SUBMITTED_DECALS {
        bail!(
            "{} decals submitted; a view accepts at most {MAX_SUBMITTED_DECALS}",
            decals.len()
        );
    }
    for (index, decal) in decals.iter().enumerate() {
        decal
            .validate()
            .map_err(|error| Error::Invalid(format!("decal {index}: {error}")))?;
    }
    let kept = decals.len().min(MAX_DECALS);
    let mut report = DecalReport {
        submitted: decals.len(),
        dropped_overflow: decals.len() - kept,
        ..Default::default()
    };
    let mut items = Vec::with_capacity(kept);
    for (index, decal) in decals.iter().take(kept).enumerate() {
        if [&decal.texture, &decal.normal_texture].contains(&&DecalTexture::Missing) {
            report.missing_textures += 1;
        }
        let (color, material) = (decal.changes_color(), decal.changes_material());
        // A decal without a response changes nothing.
        let rect = (color || material)
            .then(|| screen_rect(decal.world_from_box(), clip_from_world, render_size))
            .flatten();
        let Some(rect) = rect else {
            report.culled += 1;
            continue;
        };
        items.push(PlannedDecal {
            index,
            rect,
            color,
            material,
            uniform: DecalUniform::new(decal, world_from_clip, render_size),
        });
    }
    report.drawn = items.len();
    Ok(DecalPlan { items, report })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera() -> (Mat4, Mat4) {
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        (projection, projection.inverse())
    }

    fn at(z: f32) -> Decal {
        Decal {
            center: Vec3::new(0.0, 0.0, z),
            half_extents: Vec3::splat(0.5),
            ..Default::default()
        }
    }

    #[test]
    fn defaults_are_valid() {
        Decal::default().validate().unwrap();
    }

    /// Decals with an invalid center, rotation or extent.
    fn bad_placement() -> Vec<(&'static str, Decal)> {
        let base = Decal::default;
        vec![
            (
                "nan center",
                Decal {
                    center: Vec3::new(f32::NAN, 0.0, 0.0),
                    ..base()
                },
            ),
            (
                "inf center",
                Decal {
                    center: Vec3::new(0.0, f32::INFINITY, 0.0),
                    ..base()
                },
            ),
            (
                "huge center",
                Decal {
                    center: Vec3::splat(1e9),
                    ..base()
                },
            ),
            (
                "zero rotation",
                Decal {
                    rotation: Quat::from_xyzw(0.0, 0.0, 0.0, 0.0),
                    ..base()
                },
            ),
            (
                "nan rotation",
                Decal {
                    rotation: Quat::from_xyzw(f32::NAN, 0.0, 0.0, 1.0),
                    ..base()
                },
            ),
            (
                "zero extent",
                Decal {
                    half_extents: Vec3::new(1.0, 0.0, 1.0),
                    ..base()
                },
            ),
            (
                "negative extent",
                Decal {
                    half_extents: Vec3::new(1.0, 1.0, -1.0),
                    ..base()
                },
            ),
            (
                "nan extent",
                Decal {
                    half_extents: Vec3::new(f32::NAN, 1.0, 1.0),
                    ..base()
                },
            ),
            (
                "huge extent",
                Decal {
                    half_extents: Vec3::splat(1e9),
                    ..base()
                },
            ),
        ]
    }

    /// Decals with an invalid colour, opacity or emission.
    fn bad_appearance() -> Vec<(&'static str, Decal)> {
        let base = Decal::default;
        vec![
            (
                "albedo above one",
                Decal {
                    albedo: Vec3::new(1.5, 0.0, 0.0),
                    ..base()
                },
            ),
            (
                "albedo negative",
                Decal {
                    albedo: Vec3::new(-0.1, 0.0, 0.0),
                    ..base()
                },
            ),
            (
                "opacity above one",
                Decal {
                    opacity: 1.5,
                    ..base()
                },
            ),
            (
                "opacity negative",
                Decal {
                    opacity: -0.5,
                    ..base()
                },
            ),
            (
                "opacity nan",
                Decal {
                    opacity: f32::NAN,
                    ..base()
                },
            ),
            (
                "emissive negative",
                Decal {
                    emissive: Vec3::new(0.0, -1.0, 0.0),
                    ..base()
                },
            ),
            (
                "emissive huge",
                Decal {
                    emissive: Vec3::splat(1e6),
                    ..base()
                },
            ),
        ]
    }

    /// Decals with an invalid normal or roughness response.
    fn bad_response() -> Vec<(&'static str, Decal)> {
        let base = Decal::default;
        vec![
            (
                "normal opacity above one",
                Decal {
                    normal_opacity: 1.5,
                    ..base()
                },
            ),
            (
                "roughness above one",
                Decal {
                    roughness: 1.5,
                    ..base()
                },
            ),
            (
                "roughness nan",
                Decal {
                    roughness: f32::NAN,
                    ..base()
                },
            ),
            (
                "roughness opacity negative",
                Decal {
                    roughness_opacity: -0.5,
                    ..base()
                },
            ),
        ]
    }

    /// Decals with invalid angle or fade values.
    fn bad_fade() -> Vec<(&'static str, Decal)> {
        let base = Decal::default;
        vec![
            (
                "zero max angle",
                Decal {
                    max_angle: 0.0,
                    ..base()
                },
            ),
            (
                "max angle above half pi",
                Decal {
                    max_angle: 2.0,
                    ..base()
                },
            ),
            (
                "angle fade above max",
                Decal {
                    max_angle: 0.5,
                    angle_fade: 0.6,
                    ..base()
                },
            ),
            (
                "edge fade above one",
                Decal {
                    edge_fade: 1.5,
                    ..base()
                },
            ),
            (
                "edge fade nan",
                Decal {
                    edge_fade: f32::NAN,
                    ..base()
                },
            ),
        ]
    }

    #[test]
    fn invalid_inputs_are_rejected() {
        let invalid = [
            bad_placement(),
            bad_appearance(),
            bad_response(),
            bad_fade(),
        ];
        for (name, decal) in invalid.into_iter().flatten() {
            assert!(decal.validate().is_err(), "{name} must be rejected");
        }
    }

    #[test]
    fn boundary_values_are_accepted() {
        Decal {
            opacity: 0.0,
            edge_fade: 1.0,
            angle_fade: 0.0,
            max_angle: std::f32::consts::FRAC_PI_2,
            albedo: Vec3::ONE,
            emissive: Vec3::splat(MAX_DECAL_EMISSIVE),
            normal_opacity: 1.0,
            roughness: 0.0,
            roughness_opacity: 1.0,
            ..Default::default()
        }
        .validate()
        .unwrap();
    }

    #[test]
    fn box_matrix_and_axis_follow_the_rotation() {
        let decal = Decal {
            center: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            half_extents: Vec3::new(1.0, 2.0, 3.0),
            ..Default::default()
        };
        // Local +Z rotated a quarter turn about Y points along +X.
        assert!(decal.axis().abs_diff_eq(Vec3::X, 1e-6));
        let corner = decal
            .world_from_box()
            .transform_point3(Vec3::new(1.0, 1.0, 1.0));
        // Local (1,1,1) -> scaled (1,2,3) -> rotated (3,2,-1) -> + center.
        assert!(
            corner.abs_diff_eq(Vec3::new(4.0, 4.0, 2.0), 1e-5),
            "{corner}"
        );
        let back = decal.world_from_box().inverse().transform_point3(corner);
        assert!(back.abs_diff_eq(Vec3::ONE, 1e-5));
    }

    #[test]
    fn screen_rect_covers_visible_volumes_and_culls_the_rest() {
        let (clip_from_world, _) = camera();
        let size = [100, 100];
        let centred = screen_rect(at(-5.0).world_from_box(), clip_from_world, size).unwrap();
        // Half extent 0.5 at depth 5 with a 1 radian fov: about 20% of the view.
        assert!(
            centred.width() >= 18 && centred.width() <= 30,
            "{centred:?}"
        );
        assert!(centred.x0 < 50 && centred.x1 > 50 && centred.y0 < 50 && centred.y1 > 50);
        let mut off = at(-5.0);
        off.center.x = 50.0;
        assert_eq!(
            screen_rect(off.world_from_box(), clip_from_world, size),
            None
        );
        assert_eq!(
            screen_rect(at(5.0).world_from_box(), clip_from_world, size),
            None,
            "behind the camera"
        );
        let mut straddle = at(0.0);
        straddle.half_extents = Vec3::splat(2.0);
        assert_eq!(
            screen_rect(straddle.world_from_box(), clip_from_world, size),
            Some(PixelRect {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 100
            }),
            "a box around the camera covers the target"
        );
    }

    #[test]
    fn plan_keeps_order_counts_culled_and_reports_missing_textures() {
        let (clip_from_world, world_from_clip) = camera();
        let mut off = at(-5.0);
        off.center.x = 50.0;
        let mut missing = at(-6.0);
        missing.texture = DecalTexture::Missing;
        let decals = [at(-5.0), off, missing];
        let plan = plan(&decals, clip_from_world, world_from_clip, [64, 64]).unwrap();
        assert_eq!(plan.report.submitted, 3);
        assert_eq!(plan.report.drawn, 2);
        assert_eq!(plan.report.culled, 1);
        assert_eq!(plan.report.missing_textures, 1);
        assert_eq!(plan.report.dropped_overflow, 0);
        assert_eq!(
            plan.items.iter().map(|i| i.index).collect::<Vec<_>>(),
            [0, 2]
        );
        // A missing texture renders flat.
        assert_eq!(plan.items[1].uniform.params[3], 0.0);
    }

    #[test]
    fn overflow_keeps_the_first_decals_and_counts_the_rest() {
        let (clip_from_world, world_from_clip) = camera();
        let decals = vec![at(-5.0); MAX_DECALS + 7];
        let plan = plan(&decals, clip_from_world, world_from_clip, [64, 64]).unwrap();
        assert_eq!(plan.report.submitted, MAX_DECALS + 7);
        assert_eq!(plan.report.drawn, MAX_DECALS);
        assert_eq!(plan.report.dropped_overflow, 7);
        assert_eq!(plan.items.last().unwrap().index, MAX_DECALS - 1);
    }

    #[test]
    fn plan_rejects_invalid_and_oversized_lists() {
        let (clip_from_world, world_from_clip) = camera();
        let mut bad = at(-5.0);
        bad.opacity = 2.0;
        let error = plan(&[at(-5.0), bad], clip_from_world, world_from_clip, [8, 8]).unwrap_err();
        assert!(error.to_string().contains("decal 1"), "{error}");
        let huge = vec![at(-5.0); MAX_SUBMITTED_DECALS + 1];
        assert!(plan(&huge, clip_from_world, world_from_clip, [8, 8]).is_err());
    }

    #[test]
    fn fully_transparent_decals_are_skipped_but_emissive_ones_are_not() {
        let (clip_from_world, world_from_clip) = camera();
        let mut clear = at(-5.0);
        clear.opacity = 0.0;
        let mut glow = clear.clone();
        glow.emissive = Vec3::ONE;
        let plan = plan(&[clear, glow], clip_from_world, world_from_clip, [8, 8]).unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].index, 1);
        assert_eq!(plan.report.culled, 1);
    }

    #[test]
    fn a_decal_joins_only_the_passes_of_its_responses() {
        let (clip_from_world, world_from_clip) = camera();
        let paint = at(-5.0);
        let mut wet = at(-5.0);
        wet.opacity = 0.0;
        wet.roughness = 0.1;
        wet.roughness_opacity = 0.75;
        let mut dent = at(-5.0);
        dent.normal_opacity = 0.5;
        dent.normal_texture = DecalTexture::Missing;
        let decals = [paint, wet, dent];
        assert_eq!(
            decals.each_ref().map(Decal::changes_material),
            [false, true, true]
        );
        let plan = plan(&decals, clip_from_world, world_from_clip, [8, 8]).unwrap();
        let passes: Vec<_> = plan.items.iter().map(|i| (i.color, i.material)).collect();
        assert_eq!(passes, [(true, false), (false, true), (true, true)]);
        assert_eq!((plan.report.drawn, plan.report.culled), (3, 0));
        assert_eq!(plan.items[0].uniform.material, [0.0, 0.0, 0.5, 0.0]);
        assert_eq!(plan.items[1].uniform.material, [0.0, 0.0, 0.1, 0.75]);
        // A missing normal map leaves the plain normal and is counted.
        assert_eq!(plan.items[2].uniform.material, [0.5, 0.0, 0.5, 0.0]);
        assert_eq!(plan.report.missing_textures, 1);
    }

    #[test]
    fn uniform_encodes_the_fade_cosines() {
        let (_, world_from_clip) = camera();
        let decal = Decal {
            max_angle: 60f32.to_radians(),
            angle_fade: 20f32.to_radians(),
            edge_fade: 0.25,
            ..Default::default()
        };
        let uniform = DecalUniform::new(&decal, world_from_clip, [200, 100]);
        assert!((uniform.params[0] - 0.25).abs() < 1e-6);
        assert!((uniform.params[1] - 0.5).abs() < 1e-5);
        assert!((uniform.params[2] - 40f32.to_radians().cos()).abs() < 1e-5);
        assert_eq!(uniform.size, [200.0, 100.0, 0.005, 0.01]);
        assert_eq!(std::mem::size_of::<DecalUniform>(), 224);
    }
}
