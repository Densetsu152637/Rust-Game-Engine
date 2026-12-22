//! Fog volumes: boxes and ellipsoids of extra fog in world space.
//!
//! A volume adds the extinction `density * (1 - softness + softness * profile)`
//! to the air's inside its shape, where the profile falls from one at the centre
//! to zero at the surface: `(1 - x^2)(1 - y^2)(1 - z^2)` for a box and `1 - r^2`
//! for an ellipsoid, in the unit space of the shape. Along a ray both are
//! polynomials of degree six at most, which the four-point Gauss-Legendre rule
//! integrates exactly, so volumes need no marching.
//!
//! The functions here are the `f64` reference of `wgsl/fog_volumes.wgsl`, used by
//! the tests; the renderer calls none of them per frame.

use super::model::{height_optical_depth, optical_depth, source_radiance};
use super::{FogFrame, FogSettings, MAX_DENSITY};
use crate::error::{Result, ensure};
use bytemuck::{Pod, Zeroable};
use glam::{DMat4, DVec3, Mat4};

/// Most fog volumes of one view (`ENGINE_FOG_MAX_VOLUMES` in the shader).
pub const MAX_FOG_VOLUMES: usize = 32;

/// Nodes and weights of the four-point Gauss-Legendre rule on `-1..1`.
const GAUSS_LEGENDRE: [(f64, f64); 4] = [
    (-0.861_136_311_594_052_6, 0.347_854_845_137_453_8),
    (-0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
    (0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
    (0.861_136_311_594_052_6, 0.347_854_845_137_453_8),
];

/// Shape of a [`FogVolume`] in its unit space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FogVolumeShape {
    /// The cube from -1 to 1 on every axis.
    Box,
    /// The ball of radius one.
    Ellipsoid,
}

/// One volume of extra fog. It is lit like the rest of the view's fog.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogVolume {
    /// The unit shape.
    pub shape: FogVolumeShape,
    /// Affine transform from the unit shape to world space (relative to the
    /// applied floating origin, like the view). It holds the half extents.
    pub world_from_unit: Mat4,
    /// Extinction at the centre, 1/m.
    pub density: f32,
    /// Scattering albedo per channel.
    pub albedo: [f32; 3],
    /// Fade toward the surface, `0..=1`: zero is uniform with a hard edge, one
    /// falls to zero at the surface.
    pub softness: f32,
}

impl FogVolume {
    /// Check the values and the transform.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for a value that is not
    /// finite or out of range, and for a transform that is not affine or cannot be
    /// inverted.
    pub fn validate(&self) -> Result<()> {
        let within = |v: f32, max: f32| (0.0..=max).contains(&v);
        ensure!(
            within(self.density, MAX_DENSITY),
            "fog volume density must be 0..=10 per metre"
        );
        ensure!(
            self.albedo.into_iter().all(|v| within(v, 1.0)),
            "fog volume albedo must be 0..=1 per channel"
        );
        ensure!(
            within(self.softness, 1.0),
            "fog volume softness must be 0..=1"
        );
        ensure!(
            self.world_from_unit.is_finite()
                && self.world_from_unit.row(3) == glam::Vec4::W
                && self.world_from_unit.inverse().is_finite(),
            "fog volume transform must be finite, affine and invertible"
        );
        Ok(())
    }

    /// Origin and direction of a world-space ray in unit space.
    fn local(&self, ray: &FogRay) -> (DVec3, DVec3) {
        let unit_from_world: DMat4 = self.world_from_unit.as_dmat4().inverse();
        (
            unit_from_world.transform_point3(DVec3::from(ray.origin)),
            unit_from_world.transform_vector3(DVec3::from(ray.dir)),
        )
    }

    /// Distances at which `ray` enters and leaves the volume, or `None` when it
    /// misses.
    #[must_use]
    pub fn span(&self, ray: &FogRay) -> Option<(f64, f64)> {
        let (origin, dir) = self.local(ray);
        let (enter, leave) = match self.shape {
            FogVolumeShape::Box => {
                let slope = DVec3::select(
                    dir.abs().cmplt(DVec3::splat(1e-20)),
                    DVec3::splat(1e-20),
                    dir,
                );
                let (a, b) = (
                    (-DVec3::ONE - origin) / slope,
                    (DVec3::ONE - origin) / slope,
                );
                (a.min(b).max_element(), a.max(b).min_element())
            }
            FogVolumeShape::Ellipsoid => {
                let square = dir.length_squared();
                let closest = -origin.dot(dir) / square;
                let inside = 1.0 - (origin + dir * closest).length_squared();
                let chord = (inside.max(0.0) / square).sqrt();
                (closest - chord, closest + chord)
            }
        };
        let (enter, leave) = (enter.max(0.0), leave.min(ray.reach));
        (enter < leave).then_some((enter, leave))
    }

    /// Density relative to the centre at a point in unit space.
    fn profile(&self, p: DVec3) -> f64 {
        let fade = match self.shape {
            FogVolumeShape::Box => (DVec3::ONE - p * p).max(DVec3::ZERO).element_product(),
            FogVolumeShape::Ellipsoid => (1.0 - p.length_squared()).max(0.0),
        };
        let softness = f64::from(self.softness);
        1.0 - softness + softness * fade
    }

    /// Optical depth of the volume between the distances `start` and `end` of
    /// `ray`.
    #[must_use]
    pub fn optical_depth(&self, ray: &FogRay, start: f64, end: f64) -> f64 {
        let Some((enter, leave)) = self.span(ray) else {
            return 0.0;
        };
        let (first, last) = (enter.max(start), leave.min(end));
        if last <= first {
            return 0.0;
        }
        let (origin, dir) = self.local(ray);
        let half = 0.5 * (last - first);
        let mean: f64 = GAUSS_LEGENDRE
            .iter()
            .map(|(node, weight)| {
                0.5 * weight * self.profile(origin + dir * (first + half + half * node))
            })
            .sum();
        f64::from(self.density) * mean * (last - first)
    }
}

/// A ray through the fog, for the reference functions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogRay {
    /// Start in the space of [`FogVolume::world_from_unit`]. The air's height and
    /// noise come from [`FogFrame::camera_position`] instead.
    pub origin: [f64; 3],
    /// Unit direction.
    pub dir: [f64; 3],
    /// Metres integrated through the air.
    pub air: f64,
    /// Metres integrated through the volumes; at least `air`.
    pub reach: f64,
}

/// Mean albedo of the media along `ray`, weighted by the opacity each adds to
/// what is in front of it. Between two volume borders the media count as evenly
/// mixed, and the air as free of noise.
#[must_use]
pub fn mean_albedo(frame: &FogFrame, volumes: &[FogVolume], ray: &FogRay) -> [f64; 3] {
    let s = &frame.settings;
    let mut borders = vec![0.0, ray.reach];
    borders.extend(
        volumes
            .iter()
            .filter_map(|volume| volume.span(ray))
            .flat_map(|(enter, leave)| [enter, leave]),
    );
    borders.sort_by(f64::total_cmp);
    let air = |start: f64, end: f64| {
        let length = (end.min(ray.air) - start).max(0.0);
        let height = frame.camera_height() + ray.dir[1] * start;
        height_optical_depth(
            f64::from(s.density),
            f64::from(s.height_falloff),
            height,
            ray.dir[1],
            length,
        )
    };
    let own = DVec3::from(s.albedo.map(f64::from));
    let (mut sum, mut weights, mut before) = (DVec3::ZERO, 0.0, 0.0_f64);
    for pair in borders.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        let mut tau = air(start, end);
        let mut tint = own * tau;
        for volume in volumes {
            let depth = volume.optical_depth(ray, start, end);
            tau += depth;
            tint += DVec3::from(volume.albedo.map(f64::from)) * depth;
        }
        if tau > 0.0 {
            let weight = (-before).exp() * -(-tau).exp_m1();
            sum += tint / tau * weight;
            weights += weight;
        }
        before += tau;
    }
    if weights > 0.0 {
        (sum / weights).to_array()
    } else {
        own.to_array()
    }
}

/// [`fogged`](super::fogged) with volumes: `scene` at the end of `ray` through the
/// air of `frame` and `volumes`, lit by an unshadowed `sun` (direction toward it and
/// irradiance) and `ambient`.
#[must_use]
pub fn fogged_with_volumes(
    frame: &FogFrame,
    volumes: &[FogVolume],
    ray: &FogRay,
    scene: [f64; 3],
    sun: Option<([f64; 3], [f64; 3])>,
    ambient: [f64; 3],
) -> [f64; 3] {
    let air = if ray.air > 0.0 {
        optical_depth(frame, ray.dir, ray.air)
    } else {
        0.0
    };
    let tau: f64 = air
        + volumes
            .iter()
            .map(|volume| volume.optical_depth(ray, 0.0, ray.reach))
            .sum::<f64>();
    let tinted = FogSettings {
        albedo: mean_albedo(frame, volumes, ray).map(|v| v as f32),
        ..frame.settings
    };
    let source = source_radiance(&tinted, ray.dir, sun, ambient);
    let t = (-tau).exp();
    std::array::from_fn(|k| scene[k] * t + source[k] * (1.0 - t))
}

/// `EngineFogVolume` in `fog_medium.wgsl` (std140: five `vec4`s).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(super) struct FogVolumeUniform {
    /// Rows of the transform from world to unit space.
    unit_from_world: [[f32; 4]; 3],
    /// Albedo and extinction.
    medium: [f32; 4],
    /// Shape index and softness.
    shape: [f32; 4],
}

impl FogVolumeUniform {
    /// The GPU form of a validated `volume`.
    pub(super) fn new(volume: &FogVolume) -> Self {
        let unit_from_world = volume.world_from_unit.inverse();
        let [r, g, b] = volume.albedo;
        let shape = match volume.shape {
            FogVolumeShape::Box => 0.0,
            FogVolumeShape::Ellipsoid => 1.0,
        };
        Self {
            unit_from_world: [0, 1, 2].map(|row| unit_from_world.row(row).to_array()),
            medium: [r, g, b, volume.density],
            shape: [shape, volume.softness, 0.0, 0.0],
        }
    }
}
