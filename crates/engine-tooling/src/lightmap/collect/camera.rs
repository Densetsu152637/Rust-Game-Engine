//! The cameras of the scene: whose exposure, ambient and atmosphere the bake uses, which asset they
//! name, and the sky that they show without an atmosphere.
use super::limits::{GlobalEnvironment, IndirectSet};
use super::{Matrix, matrix_of};
use crate::lightmap::atmosphere::Air;
use crate::lightmap::{LightmapToolError, Result, ToolWarning};
use engine_lightmap::{LightmapError, Sky};
use engine_project::Scene;
use engine_project::raytracing::RayTracing;
use engine_project::rendering3d::Camera3D;
use engine_render_pipeline::indirect::DiffusePolynomial;
use std::collections::BTreeMap;
use std::path::Path;

/// The render feature that ray-traced diffuse GI runs as (`rt_names::GI` of `engine-desktop`).
const RT_GI_FEATURE: &str = "engine.rt.gi";
/// Largest relative difference between the cube and its diffuse coefficients without a warning.
const ENVIRONMENT_TOLERANCE: f32 = 0.05;
/// Fewest samples along the edge of a cube face when the cube is integrated.
const FACE_SAMPLES: u32 = 32;

struct SceneCamera<'a> {
    id: &'a str,
    camera: &'a Camera3D,
    ray_tracing: Option<&'a RayTracing>,
}

/// Every `Camera3D` of the scene, active or not, in entity ID order.
pub(super) struct SceneCameras<'a> {
    all: Vec<SceneCamera<'a>>,
    /// Index in `all`.
    pub(super) primary: usize,
}

impl<'a> SceneCameras<'a> {
    /// Finds the cameras and the primary one: `requested`, else the first active one by ID, as
    /// the runtime chooses it, else the first one.
    ///
    /// # Errors
    /// Returns [`LightmapToolError::NoCamera`], and `lightmap.setting` when `requested` is not a
    /// camera.
    pub(super) fn read(scene: &'a Scene, requested: Option<&str>) -> Result<Self> {
        let mut all: Vec<SceneCamera<'a>> = scene
            .entities
            .iter()
            .filter_map(|entity| {
                Some(SceneCamera {
                    id: &entity.id,
                    camera: entity.components.camera3d.as_ref()?,
                    ray_tracing: entity.components.ray_tracing.as_ref(),
                })
            })
            .collect();
        if all.is_empty() {
            return Err(LightmapToolError::NoCamera);
        }
        all.sort_by_key(|camera| camera.id);
        let primary = match requested {
            Some(id) => all
                .iter()
                .position(|camera| camera.id == id)
                .ok_or_else(|| LightmapError::Setting {
                    name: "camera",
                    message: format!("{id} is not a Camera3D of the scene"),
                })?,
            None => all
                .iter()
                .position(|camera| camera.camera.active)
                .unwrap_or(0),
        };
        Ok(Self { all, primary })
    }

    fn primary(&self) -> &'a Camera3D {
        self.all[self.primary].camera
    }
    pub(super) fn exposure(&self) -> f32 {
        self.primary().lighting.exposure
    }
    pub(super) fn ambient(&self) -> f32 {
        self.primary().lighting.ambient
    }

    /// The cameras that author an atmosphere, active or not.
    pub(super) fn with_atmosphere(&self) -> impl Iterator<Item = &'a str> {
        self.all
            .iter()
            .filter(|camera| camera.camera.atmosphere.is_some())
            .map(|camera| camera.id)
    }

    /// Every camera with its active atmosphere. `worlds` holds the matrices of those with one.
    ///
    /// # Errors
    /// Returns [`LightmapToolError::AtmosphereUnsupported`] with the cameras whose settings are out
    /// of range.
    pub(super) fn airs(
        &self,
        worlds: &BTreeMap<&str, Matrix>,
    ) -> Result<Vec<(&'a str, Option<Air>)>> {
        let mut airs = Vec::with_capacity(self.all.len());
        let mut cameras = Vec::new();
        for SceneCamera { id, camera, .. } in &self.all {
            if camera.atmosphere.is_none() {
                airs.push((*id, None));
                continue;
            }
            let [_, height, ..] = matrix_of(worlds, id)?[3];
            match Air::of(camera, height) {
                Ok(air) => airs.push((*id, air)),
                Err(_) => cameras.push((*id).to_owned()),
            }
        }
        if !cameras.is_empty() {
            return Err(LightmapToolError::AtmosphereUnsupported { cameras });
        }
        Ok(airs)
    }

    /// The one `indirect` asset that the cameras name, if any does.
    ///
    /// # Errors
    /// Returns [`LightmapToolError::CameraConflict`] when they name more than one.
    pub(super) fn named_asset(&self) -> Result<Option<&'a str>> {
        let named = |camera: &SceneCamera<'a>| camera.camera.lighting.indirect.as_deref();
        let Some(target) =
            named(&self.all[self.primary]).or_else(|| self.all.iter().find_map(named))
        else {
            return Ok(None);
        };
        for camera in &self.all {
            if let Some(asset) = named(camera).filter(|asset| *asset != target) {
                return Err(LightmapToolError::CameraConflict {
                    camera: camera.id.to_owned(),
                    asset: asset.to_owned(),
                    target: target.to_owned(),
                });
            }
        }
        Ok(Some(target))
    }

    /// The cameras without an asset, which the publish points at the target.
    pub(super) fn without_asset(&self) -> Vec<String> {
        self.all
            .iter()
            .filter(|camera| camera.camera.lighting.indirect.is_none())
            .map(|camera| camera.id.to_owned())
            .collect()
    }

    /// Cameras that will show the maps with a wrong brightness, or not at all.
    pub(super) fn warnings(&self) -> Vec<ToolWarning> {
        let baked = self.exposure();
        let mut warnings = Vec::new();
        for camera in &self.all {
            let exposure = camera.camera.lighting.exposure;
            if exposure != baked {
                warnings.push(ToolWarning::CameraExposureDiffers {
                    camera: camera.id.to_owned(),
                    exposure,
                });
            }
        }
        for camera in self.all.iter().filter(|camera| replaces_diffuse(camera)) {
            warnings.push(ToolWarning::ScreenGiReplacesLightmap {
                camera: camera.id.to_owned(),
            });
        }
        warnings
    }
}

/// Whether the camera asks for diffuse GI, the result of which the shader takes in place of the
/// baked term. An explicit feature override wins over the effect's own switch.
fn replaces_diffuse(camera: &SceneCamera<'_>) -> bool {
    camera
        .ray_tracing
        .is_some_and(|ray_tracing| ray_tracing.diffuse_gi.enabled)
        && camera.camera.render_features.get(RT_GI_FEATURE) != Some(&false)
}

/// The sky of the target as it will be after publishing, without an atmosphere: its global environment, or the same
/// `ambient` from every direction without one. Both are exposed values as authored.
///
/// # Errors
/// Returns the errors of [`IndirectSet::global`].
pub(super) fn baked_sky(
    root: &Path,
    target: Option<(&str, &IndirectSet)>,
    ambient: f32,
    warnings: &mut Vec<ToolWarning>,
) -> Result<Sky> {
    let Some((asset, set)) = target else {
        return Ok(Sky::Constant([ambient; 3]));
    };
    let Some(global) = set.global(root)? else {
        return Ok(Sky::Constant([ambient; 3]));
    };
    let relative = environment_mismatch(&global).map_err(|error| LightmapError::Input {
        entity: asset.to_owned(),
        message: error.to_string(),
    })?;
    if relative > ENVIRONMENT_TOLERANCE {
        warnings.push(ToolWarning::EnvironmentMismatch {
            asset: asset.to_owned(),
            relative,
        });
    }
    Ok(Sky::Cube {
        edge: global.edge,
        faces: global.faces,
        rotation: global.lighting.rotation,
        intensity: global.lighting.intensity,
    })
}

/// The largest difference, over the six axes of the cube, between the diffuse light of the cube
/// and that of the coefficients which the renderer uses, relative to the brighter of the two.
fn environment_mismatch(
    global: &GlobalEnvironment,
) -> std::result::Result<f32, engine_render_pipeline::Error> {
    let coefficients = DiffusePolynomial::new(global.diffuse)?;
    let cube = axis_irradiance(global.edge, &global.faces);
    let mut largest = 0.0f32;
    for (axis, cube) in cube.into_iter().enumerate() {
        let mut direction = [0.0f32; 3];
        direction[axis / 2] = if axis % 2 == 0 { 1.0 } else { -1.0 };
        let renderer = coefficients.evaluate(direction.into())?.to_array();
        let brightest = renderer.iter().chain(&cube).copied().fold(0.0, f32::max);
        for (a, b) in renderer.into_iter().zip(cube) {
            if brightest > 0.0 {
                largest = largest.max((a - b).abs() / brightest);
            }
        }
    }
    Ok(largest)
}

/// Irradiance / pi of surfaces that face +X, -X, +Y, -Y, +Z and -Z under the cube.
fn axis_irradiance(edge: u32, faces: &[Vec<[f32; 3]>; 6]) -> [[f32; 3]; 6] {
    // A power of two like `edge`, so that each sample lies inside one texel.
    let steps = edge.max(FACE_SAMPLES);
    let per_texel = steps / edge;
    let mut light = [[0.0f64; 3]; 6];
    let mut weights = [0.0f64; 6];
    for (face, texels) in faces.iter().enumerate() {
        for row in 0..steps {
            for column in 0..steps {
                let index =
                    (row / per_texel) as usize * edge as usize + (column / per_texel) as usize;
                let Some(texel) = texels.get(index) else {
                    continue;
                };
                let at = |cell: u32| (f64::from(cell) + 0.5) / f64::from(steps) * 2.0 - 1.0;
                let direction = cube_direction(face, at(column), at(row));
                let square: f64 = direction.iter().map(|v| v * v).sum();
                for (axis, (light, total)) in light.iter_mut().zip(&mut weights).enumerate() {
                    let sign = if axis % 2 == 0 { 1.0 } else { -1.0 };
                    // The cosine over the length, times the solid angle over the cell's area.
                    let weight = (sign * direction[axis / 2]).max(0.0) / (square * square);
                    *total += weight;
                    for (sum, value) in light.iter_mut().zip(texel) {
                        *sum += weight * f64::from(*value);
                    }
                }
            }
        }
    }
    std::array::from_fn(|axis| light[axis].map(|sum| (sum / weights[axis]) as f32))
}

/// The direction through (`s`, `t`) of a face; `s` runs right and `t` down, both -1..1. The
/// inverse of the table in `docs/rendering-indirect.md`.
pub(in crate::lightmap) fn cube_direction(face: usize, s: f64, t: f64) -> [f64; 3] {
    match face {
        0 => [1.0, -t, -s],
        1 => [-1.0, -t, s],
        2 => [s, 1.0, t],
        3 => [s, -1.0, -t],
        4 => [s, -t, 1.0],
        _ => [-s, -t, -1.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_project::indirect::EnvironmentLightingAsset;

    fn global(faces: [Vec<[f32; 3]>; 6], diffuse: [[f32; 3]; 9]) -> GlobalEnvironment {
        GlobalEnvironment {
            edge: 1,
            faces,
            lighting: EnvironmentLightingAsset {
                environment: 0,
                rotation: [0.0, 0.0, 0.0, 1.0],
                intensity: 1.0,
            },
            diffuse,
        }
    }
    fn constant(value: f32) -> [[f32; 3]; 9] {
        let mut diffuse = [[0.0; 3]; 9];
        diffuse[0] = [value; 3];
        diffuse
    }

    #[test]
    fn a_constant_cube_gives_its_radiance_on_every_axis() {
        let faces: [Vec<[f32; 3]>; 6] = std::array::from_fn(|_| vec![[2.0, 1.0, 0.5]]);
        for axis in axis_irradiance(1, &faces) {
            for (value, expected) in axis.into_iter().zip([2.0, 1.0, 0.5]) {
                assert!((value - expected).abs() < 1e-6);
            }
        }
    }

    /// The cosine-weighted share of the face straight ahead is the form factor of a square of
    /// half edge 1 at distance 1: 4 / pi x atan(1 / sqrt 2) / sqrt 2 = 0.55413.
    #[test]
    fn a_lit_face_lights_its_own_axis_most_and_the_opposite_one_not() {
        for lit in 0..6 {
            let faces: [Vec<[f32; 3]>; 6] =
                std::array::from_fn(|face| vec![[if face == lit { 1.0 } else { 0.0 }; 3]]);
            for (axis, value) in axis_irradiance(1, &faces).into_iter().enumerate() {
                // The other four axes share the rest equally: (1 - 0.55413) / 4.
                let expected = if axis == lit {
                    0.554_13
                } else if axis / 2 == lit / 2 {
                    0.0
                } else {
                    0.111_47
                };
                assert!(
                    (value[0] - expected).abs() < 2e-3,
                    "face {lit}, axis {axis}: {}",
                    value[0]
                );
            }
        }
    }

    #[test]
    fn a_mismatch_is_relative_to_the_brighter_side() {
        let faces: [Vec<[f32; 3]>; 6] = std::array::from_fn(|_| vec![[2.0; 3]]);
        let relative =
            |value: f32| environment_mismatch(&global(faces.clone(), constant(value))).unwrap();
        assert!(relative(2.0) < 1e-5);
        assert!((relative(1.5) - 0.25).abs() < 1e-5);
        assert!((relative(4.0) - 0.5).abs() < 1e-5);
        assert!((relative(0.0) - 1.0).abs() < 1e-5);
        let dark: [Vec<[f32; 3]>; 6] = std::array::from_fn(|_| vec![[0.0; 3]]);
        assert_eq!(
            environment_mismatch(&global(dark, constant(0.0))).unwrap(),
            0.0
        );
    }

    /// The table of `docs/rendering-indirect.md`, applied to the direction, gives s and t back.
    #[test]
    fn cube_directions_invert_the_documented_table() {
        let (s, t) = (0.25, -0.5);
        for face in 0..6 {
            let [x, y, z] = cube_direction(face, s, t);
            let (major, back) = match face {
                0 => (x, [-z, -y]),
                1 => (-x, [z, -y]),
                2 => (y, [x, z]),
                3 => (-y, [x, -z]),
                4 => (z, [x, -y]),
                _ => (-z, [-x, -y]),
            };
            assert!(major > 0.0, "face {face}");
            assert_eq!(back, [s, t], "face {face}");
        }
    }
}
