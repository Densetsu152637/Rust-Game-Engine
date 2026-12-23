//! The light that a ray meets when it leaves the scene.
use super::input_error;
use super::path::product;
use crate::error::Result;
use crate::settings::SkyMode;
use crate::types::Sky;
use engine_bvh::math::{Vec3, dot};
use glam::{DQuat, DVec3};

/// The entity that errors about the sky name.
const ENTITY: &str = "sky";

pub(super) enum SkyLight<'a> {
    None,
    Constant([f32; 3]),
    Cube {
        edge: usize,
        faces: &'a [Vec<[f32; 3]>; 6],
        /// The axes of the cube in world space.
        axes: [Vec3; 3],
        intensity: f32,
    },
}

impl<'a> SkyLight<'a> {
    /// Checks the sky. With [`SkyMode::Realtime`], the maps leave it out whatever it holds.
    pub(super) fn new(sky: &'a Sky, mode: SkyMode) -> Result<Self> {
        let light = |value: &[f32]| value.iter().all(|v| v.is_finite() && *v >= 0.0);
        match sky {
            _ if mode == SkyMode::Realtime => Ok(Self::None),
            Sky::None => Ok(Self::None),
            Sky::Constant(radiance) => {
                if !light(radiance) {
                    return Err(input_error(
                        ENTITY,
                        "the radiance is negative or not finite",
                    ));
                }
                Ok(Self::Constant(*radiance))
            }
            Sky::Cube {
                edge,
                faces,
                rotation,
                intensity,
            } => {
                let texels = u64::from(*edge) * u64::from(*edge);
                if texels == 0 || faces.iter().any(|face| face.len() as u64 != texels) {
                    let message = format!("a face does not hold {edge}x{edge} texels");
                    return Err(input_error(ENTITY, message));
                }
                if !light(&[*intensity]) || !faces.iter().all(|face| light(face.as_flattened())) {
                    return Err(input_error(ENTITY, "a value is negative or not finite"));
                }
                let rotation = DQuat::from_array(rotation.map(f64::from));
                let length2 = rotation.length_squared();
                if !(length2 > 0.0 && length2.is_finite()) {
                    return Err(input_error(ENTITY, "the rotation is not a unit quaternion"));
                }
                let rotation = rotation.normalize();
                Ok(Self::Cube {
                    edge: *edge as usize,
                    faces,
                    axes: [DVec3::X, DVec3::Y, DVec3::Z]
                        .map(|axis| (rotation * axis).as_vec3().to_array()),
                    intensity: *intensity,
                })
            }
        }
    }

    /// The radiance that arrives from `direction`.
    ///
    /// The cube is read at mip 0 without filtering. The components of a world direction along the
    /// turned axes are the inverse rotation of it, as in `indirect/material.wgsl:51`.
    pub(super) fn radiance(&self, direction: Vec3) -> [f32; 3] {
        match self {
            Self::None => [0.0; 3],
            Self::Constant(radiance) => *radiance,
            Self::Cube {
                edge,
                faces,
                axes,
                intensity,
            } => {
                let (face, coordinates) = cube_face(axes.map(|axis| dot(axis, direction)));
                // The cast turns a value that is not a number into 0.
                let [column, row] = coordinates
                    .map(|at| (((at + 1.0) * 0.5 * *edge as f32) as usize).min(edge - 1));
                let texel = faces[face].get(row * edge + column).copied();
                texel
                    .unwrap_or_default()
                    .map(|value| product(value, *intensity))
            }
        }
    }
}

/// The face that a direction in the space of the cube points at, and the coordinates there, both
/// within -1..=1: the table in `docs/rendering-indirect.md`.
fn cube_face([x, y, z]: Vec3) -> (usize, [f32; 2]) {
    let [far_x, far_y, far_z] = [x.abs(), y.abs(), z.abs()];
    if far_x >= far_y && far_x >= far_z {
        if x >= 0.0 {
            (0, [-z / far_x, -y / far_x])
        } else {
            (1, [z / far_x, -y / far_x])
        }
    } else if far_y >= far_z {
        if y >= 0.0 {
            (2, [x / far_y, z / far_y])
        } else {
            (3, [x / far_y, -z / far_y])
        }
    } else if z >= 0.0 {
        (4, [x / far_z, -y / far_z])
    } else {
        (5, [-x / far_z, -y / far_z])
    }
}
