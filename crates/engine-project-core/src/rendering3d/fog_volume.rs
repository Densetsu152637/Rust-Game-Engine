//! The `FogVolume` component: a box or sphere of extra fog in the world.
use crate::{Error, Result};
use bevy_ecs::prelude::Component;
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;

/// Most enabled fog volumes of one extracted frame (the renderer's limit).
pub const MAX_FOG_VOLUMES: usize = 32;

/// Allowed box sizes and sphere radii of a fog volume, in local metres.
pub const FOG_VOLUME_EXTENT_RANGE: RangeInclusive<f32> = 0.01..=100_000.0;

/// The region a fog volume fills, in the entity's local space and centred on it.
/// The Transform places, turns and scales it, so a sphere can become an ellipsoid.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum FogVolumeShape3D {
    /// A box of full extents `size`.
    Box {
        /// Full extents along the local axes.
        size: [f32; 3],
    },
    /// A sphere.
    Sphere {
        /// Sphere radius.
        radius: f32,
    },
}

impl Default for FogVolumeShape3D {
    fn default() -> Self {
        Self::Box { size: [10.0; 3] }
    }
}

impl FogVolumeShape3D {
    /// Half extents along the local axes.
    pub fn half_extents(&self) -> [f32; 3] {
        match *self {
            Self::Box { size } => size.map(|v| 0.5 * v),
            Self::Sphere { radius } => [radius; 3],
        }
    }
}

/// Extra fog inside a box or sphere. It adds to the fog of the camera
/// (`Camera3D.fog`) and is lit like it; without a camera fog the volumes are the only
/// fog, lit with the defaults of [`Fog3D`](crate::rendering3d::Fog3D). Needs a
/// Transform. See docs/rendering-fog.md.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct FogVolume {
    /// Format version.
    pub version: u32,
    /// Whether the volume is drawn.
    pub enabled: bool,
    /// The region it fills.
    pub shape: FogVolumeShape3D,
    /// Extinction at the centre, 1/m, `0..=10`.
    pub density: f32,
    /// Scattering albedo (fog colour under white light), per channel.
    pub albedo: [f32; 3],
    /// Fade toward the surface, `0..=1`: 0 is uniform with a hard edge, 1 falls to
    /// zero at the surface.
    pub softness: f32,
}

impl Default for FogVolume {
    fn default() -> Self {
        Self {
            version: 1,
            enabled: true,
            shape: FogVolumeShape3D::default(),
            density: 0.1,
            albedo: [0.8, 0.85, 0.9],
            softness: 0.5,
        }
    }
}

impl FogVolume {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `fog_volume.invalid` when a value is out of range or not finite.
    pub fn validate(&self) -> Result<()> {
        let within = |v: f32, max: f32| (0.0..=max).contains(&v);
        let sizes = match self.shape {
            FogVolumeShape3D::Box { size } => size,
            FogVolumeShape3D::Sphere { radius } => [radius; 3],
        };
        if self.version != 1
            || !sizes.iter().all(|v| FOG_VOLUME_EXTENT_RANGE.contains(v))
            || !within(self.density, 10.0)
            || !self.albedo.into_iter().all(|v| within(v, 1.0))
            || !within(self.softness, 1.0)
        {
            return Err(Error::new(
                "fog_volume.invalid",
                "FogVolume needs version 1, box size or sphere radius 0.01..100000 m, density 0..10 per metre, albedo 0..1 and softness 0..1, all finite",
            ));
        }
        Ok(())
    }
}

/// An enabled fog volume extracted with its world transform.
#[derive(Clone, Debug, PartialEq)]
pub struct FogVolumeInstance3D {
    /// Entity ID.
    pub id: String,
    /// The volume component.
    pub volume: FogVolume,
    /// World transform of its entity, relative to the applied floating origin.
    pub world: [[f32; 4]; 4],
}

impl FogVolumeInstance3D {
    /// The transform from the unit shape (the cube from -1 to 1 or the ball of radius
    /// one) to world space.
    ///
    /// # Errors
    /// Returns `render.fog_volume.transform` when it is not finite or cannot be
    /// inverted, because the entity is scaled to nothing or out of range.
    pub fn world_from_unit(&self) -> Result<Mat4> {
        let half_extents = Vec3::from(self.volume.shape.half_extents());
        let matrix = Mat4::from_cols_array_2d(&self.world) * Mat4::from_scale(half_extents);
        if !matrix.is_finite() || !matrix.inverse().is_finite() {
            return Err(Error::new(
                "render.fog_volume.transform",
                format!(
                    "{}: the FogVolume's world transform cannot be inverted",
                    self.id
                ),
            ));
        }
        Ok(matrix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bad(change: impl FnOnce(&mut FogVolume)) -> bool {
        let mut volume = FogVolume::default();
        change(&mut volume);
        volume
            .validate()
            .is_err_and(|error| error.to_string().contains("FogVolume needs"))
    }

    #[test]
    fn every_range_is_enforced_and_non_finite_values_are_rejected() {
        FogVolume::default().validate().unwrap();
        assert!(bad(|v| v.version = 2));
        for value in [-0.1, 10.5, f32::NAN, f32::INFINITY] {
            assert!(bad(|v| v.density = value), "density {value}");
        }
        for value in [-0.1, 1.1, f32::NAN] {
            assert!(bad(|v| v.albedo[2] = value), "albedo {value}");
            assert!(bad(|v| v.softness = value), "softness {value}");
        }
        for value in [0.0, -1.0, 1.0e6, f32::NAN, f32::INFINITY] {
            assert!(
                bad(|v| v.shape = FogVolumeShape3D::Box {
                    size: [1.0, value, 1.0]
                }),
                "size {value}"
            );
            assert!(
                bad(|v| v.shape = FogVolumeShape3D::Sphere { radius: value }),
                "radius {value}"
            );
        }
        FogVolume {
            shape: FogVolumeShape3D::Sphere { radius: 100_000.0 },
            density: 0.0,
            albedo: [0.0, 1.0, 0.0],
            softness: 1.0,
            ..Default::default()
        }
        .validate()
        .unwrap();
    }

    #[test]
    fn json_is_closed_and_round_trips() {
        let volume: FogVolume = serde_json::from_value(serde_json::json!({
            "shape": {"type": "sphere", "radius": 3.0}, "density": 0.4}))
        .unwrap();
        assert_eq!(volume.shape, FogVolumeShape3D::Sphere { radius: 3.0 });
        assert!(volume.enabled && volume.version == 1);
        let back: FogVolume =
            serde_json::from_value(serde_json::to_value(&volume).unwrap()).unwrap();
        assert_eq!(back, volume);
        for unknown in [
            serde_json::json!({"colour": 1}),
            serde_json::json!({"shape": {"type": "cone"}}),
        ] {
            assert!(serde_json::from_value::<FogVolume>(unknown).is_err());
        }
    }

    #[test]
    fn the_unit_transform_holds_the_half_extents_and_rejects_collapsed_entities() {
        let mut instance = FogVolumeInstance3D {
            id: "mist".into(),
            volume: FogVolume {
                shape: FogVolumeShape3D::Box {
                    size: [2.0, 4.0, 6.0],
                },
                ..Default::default()
            },
            world: Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0)).to_cols_array_2d(),
        };
        let corner = instance
            .world_from_unit()
            .unwrap()
            .transform_point3(Vec3::ONE);
        assert_eq!(corner, Vec3::new(2.0, 4.0, 6.0));
        for scale in [0.0, 1.0e-30, f32::INFINITY] {
            instance.world = Mat4::from_scale(Vec3::splat(scale)).to_cols_array_2d();
            let error = instance.world_from_unit().unwrap_err();
            assert!(error.to_string().contains("mist"), "{scale}: {error}");
        }
    }
}
