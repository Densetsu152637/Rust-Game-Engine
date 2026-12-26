//! Per-entity mesh components: LOD levels, occluder, lightmap and material.
use crate::{Error, Result};
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};

/// Additional authored mesh levels for a MeshRenderer. Level zero is its
/// `mesh`; `meshes` contains successively coarser levels.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct MeshLods {
    /// Format version; must be 1.
    pub version: u32,
    /// Coarser mesh asset IDs, at most seven.
    pub meshes: Vec<String>,
    /// One screen-height threshold per level, including level zero.
    pub thresholds: Vec<f32>,
    /// Hysteresis between LOD switches.
    pub hysteresis: f32,
}

impl Default for MeshLods {
    fn default() -> Self {
        Self {
            version: 1,
            meshes: Vec::new(),
            thresholds: vec![1.0],
            hysteresis: 0.1,
        }
    }
}

impl MeshLods {
    /// The screen-size selection policy.
    pub fn policy(&self) -> engine_mesh_lod::ScreenSizeLods {
        engine_mesh_lod::ScreenSizeLods {
            thresholds: self.thresholds.clone(),
            cull_below: None,
            hysteresis: self.hysteresis,
        }
    }

    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `mesh_lods.invalid` when the version, mesh list or thresholds are invalid.
    pub fn validate(&self) -> Result<()> {
        if self.version != 1
            || self.meshes.len() > 7
            || self.thresholds.len() != self.meshes.len() + 1
            || self.meshes.iter().any(String::is_empty)
            || self.policy().validate().is_err()
        {
            return Err(Error::new(
                "mesh_lods.invalid",
                "MeshLods requires version 1, at most seven additional meshes, and one strictly decreasing screen-height threshold per level",
            ));
        }
        Ok(())
    }
}

/// Explicit permission for a mesh entity to be considered as a Hi-Z depth
/// writer. Native eligibility and the per-view budget are checked separately.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct HiZOccluder {
    /// Format version; must be 1.
    pub version: u32,
    /// Whether the mesh is used as a trusted-depth occluder.
    pub enabled: bool,
}

impl Default for HiZOccluder {
    fn default() -> Self {
        Self {
            version: 1,
            enabled: true,
        }
    }
}

impl HiZOccluder {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns an error when the version is unsupported.
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(Error::new(
                "hiz_occluder.invalid",
                "HiZOccluder requires version 1",
            ));
        }
        Ok(())
    }
}

/// How a baked lightmap combines with the probe or ambient diffuse of a draw.
/// Specular image-based lighting is never affected.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LightmapMode {
    /// The lightmap supplies the diffuse indirect term.
    #[default]
    Replace,
    /// The lightmap diffuse is added to the probe or ambient diffuse.
    Add,
}

/// Binds a mesh entity to one supplied lightmap of the active camera's
/// `Camera3D.lighting.indirect` asset. The mesh (and each `MeshLods` level)
/// must carry a second UV set; sampling uses `uv2 * scale + offset`, so
/// entities sharing one mesh can address different atlas regions. Supplied
/// data only: nothing here bakes, unwraps or denoises. Applies to the built-in
/// lit shader; a `MeshMaterial.shader` makes the binding an error.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct MeshLightmap {
    /// Format version; must be 1.
    pub version: u32,
    /// Index into the indirect asset's `lightmaps`.
    pub lightmap: usize,
    /// Atlas region size as a fraction of the lightmap, each within (0, 1].
    pub scale: [f32; 2],
    /// Atlas region origin as a fraction of the lightmap; the region must fit.
    pub offset: [f32; 2],
    /// How the lightmap combines with the lighting.
    pub mode: LightmapMode,
}

impl Default for MeshLightmap {
    fn default() -> Self {
        Self {
            version: 1,
            lightmap: 0,
            scale: [1.0, 1.0],
            offset: [0.0, 0.0],
            mode: LightmapMode::Replace,
        }
    }
}

impl MeshLightmap {
    /// Most lightmaps one indirect asset (and the native set) holds.
    pub const MAX_LIGHTMAPS: usize = crate::indirect::MAX_LIGHTMAPS;

    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `mesh_lightmap.invalid` when the version, lightmap index or atlas region is invalid.
    pub fn validate(&self) -> Result<()> {
        let bad = |message: &str| Err(Error::new("mesh_lightmap.invalid", message));
        if self.version != 1 {
            return bad("MeshLightmap requires version 1");
        }
        if self.lightmap >= Self::MAX_LIGHTMAPS {
            return bad("MeshLightmap.lightmap must be below 8");
        }
        if !self.scale.iter().chain(&self.offset).all(|v| v.is_finite()) {
            return bad("MeshLightmap scale and offset must be finite");
        }
        // The native instance stores each as an unsigned 16-bit fraction.
        if !self
            .scale
            .iter()
            .all(|&s| (1.0 / 65535.0..=1.0).contains(&s))
        {
            return bad("MeshLightmap.scale must be within 1/65535..=1 on both axes");
        }
        if !self.offset.iter().all(|&o| (0.0..=1.0).contains(&o)) {
            return bad("MeshLightmap.offset must be within 0..=1 on both axes");
        }
        if (0..2).any(|i| self.offset[i] + self.scale[i] > 1.0 + 1e-6) {
            return bad("MeshLightmap region (offset + scale) must lie inside the atlas");
        }
        Ok(())
    }
}

/// Quadrature budget for direct-light diffusion.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SubsurfaceQuality {
    /// Four off-center samples per light.
    #[default]
    Low,
    /// Twelve off-center samples per light.
    High,
}

/// Local diffusion of direct light in the built-in 3D material.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Subsurface {
    /// RGB diffusion lengths in metres, zero keeps that channel local.
    pub distance: [f32; 3],
    /// Fraction of diffuse light to redistribute.
    pub strength: f32,
    /// RGB fraction of scattered light retained.
    pub tint: [f32; 3],
    /// Optional slab thickness in metres for backlighting.
    pub thickness: Option<f32>,
    /// Multiply thickness by metallic-roughness red.
    pub thickness_from_red: bool,
    /// Samples per light.
    pub quality: SubsurfaceQuality,
}

impl Default for Subsurface {
    fn default() -> Self {
        Self {
            distance: [0.003, 0.001, 0.0005],
            strength: 0.5,
            tint: [1.0; 3],
            thickness: None,
            thickness_from_red: false,
            quality: SubsurfaceQuality::Low,
        }
    }
}

impl Subsurface {
    fn valid(self, mapped: bool) -> bool {
        self.distance.into_iter().all(|v| (0.0..=1.0).contains(&v))
            && self.tint.into_iter().all(|v| (0.0..=1.0).contains(&v))
            && (0.0..=1.0).contains(&self.strength)
            && self.thickness.is_none_or(|v| (0.0..=1.0).contains(&v))
            && (!self.thickness_from_red || (mapped && self.thickness.is_some()))
    }
}

/// Material of a mesh draw.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct MeshMaterial {
    /// Format version; must be 1.
    pub version: u32,
    /// Custom shader asset; `None` uses the built-in lit shader.
    pub shader: Option<String>,
    /// Base color texture asset.
    pub texture: Option<String>,
    /// Metallic-roughness texture asset.
    pub metallic_roughness_texture: Option<String>,
    /// Normal map asset.
    pub normal_texture: Option<String>,
    /// Optional built-in direct diffuse scattering profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subsurface: Option<Subsurface>,
    /// Normal map strength (0 to 10).
    pub normal_scale: f32,
    /// RGBA multiplier in 0..=1.
    pub tint: [f32; 4],
    /// Skip lighting.
    pub unlit: bool,
    /// Draw blended.
    pub transparent: bool,
    /// Metallic factor (0 to 1).
    pub metallic: f32,
    /// Roughness factor (0 to 1).
    pub roughness: f32,
    /// Whether the draw casts shadows.
    pub cast_shadows: bool,
    /// Whether the draw receives shadows.
    pub receive_shadows: bool,
}
impl Default for MeshMaterial {
    fn default() -> Self {
        Self {
            version: 1,
            shader: None,
            texture: None,
            metallic_roughness_texture: None,
            normal_texture: None,
            subsurface: None,
            normal_scale: 1.0,
            tint: [1.0; 4],
            unlit: false,
            transparent: false,
            metallic: 0.0,
            roughness: 0.5,
            cast_shadows: true,
            receive_shadows: true,
        }
    }
}
impl MeshMaterial {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `material.invalid` when the version, a factor, the tint or an asset reference is
    /// invalid.
    pub fn validate(&self) -> Result<()> {
        if let Some(profile) = self.subsurface
            && !profile.valid(self.metallic_roughness_texture.is_some())
        {
            return Err(Error::new(
                "material.invalid",
                "Subsurface factors and distances must be in 0..1. Red-channel thickness needs a thickness and metallic-roughness texture.",
            ));
        }
        if self.version != 1
            || !self.metallic.is_finite()
            || !(0.0..=1.0).contains(&self.metallic)
            || !self.roughness.is_finite()
            || !(0.0..=1.0).contains(&self.roughness)
            || !self
                .tint
                .iter()
                .all(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0)
            || self.shader.as_ref().is_some_and(String::is_empty)
            || self.texture.as_ref().is_some_and(String::is_empty)
            || self
                .metallic_roughness_texture
                .as_ref()
                .is_some_and(String::is_empty)
            || self.normal_texture.as_ref().is_some_and(String::is_empty)
            || !self.normal_scale.is_finite()
            || !(0.0..=10.0).contains(&self.normal_scale)
        {
            return Err(Error::new(
                "material.invalid",
                "Material requires version 1, nonempty asset references, finite RGBA/metallic/roughness in 0..1 and normal_scale in 0..10",
            ));
        }
        Ok(())
    }
}
