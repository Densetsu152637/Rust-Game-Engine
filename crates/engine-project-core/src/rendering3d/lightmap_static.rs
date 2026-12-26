//! The `LightmapStatic` component: marks a mesh or light as static for lightmap baking.
use crate::{Error, Result};
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;

/// Allowed values of [`LightmapStatic::density`].
const DENSITY_RANGE: RangeInclusive<f32> = 0.01..=100.0;

/// Marks a mesh or light as static for lightmap baking. The mark is authoring data for
/// `engine project lightmaps`. The bake binds the finished maps
/// with [`MeshLightmap`](crate::rendering3d::MeshLightmap).
///
/// Scene validation requires a `MeshRenderer` or a light on the same entity. `density`,
/// `receive` and `side` describe the mesh, so on a light without a mesh they must keep their
/// defaults.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct LightmapStatic {
    /// Format version; must be 1.
    pub version: u32,
    /// Multiplier on the texels per metre that a bake gives this mesh, `0.01..=100`.
    pub density: f32,
    /// Whether the mesh gets a lightmap region of its own. A mesh that does not still blocks
    /// and reflects light for the others.
    pub receive: bool,
    /// The side of the surface whose light the region holds.
    pub side: LightmapSide,
    /// Which terms to bake for enabled lights on this entity.
    pub bake: LightBake,
}

/// Which light contributions belong in the lightmap.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LightBake {
    /// Keep direct light live.
    #[default]
    Indirect,
    /// Include direct diffuse light and omit the published light from the live frame.
    All,
}

/// The enabled lights included in the direct term of a published scene.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BakedLights {
    /// Indirect asset containing the maps.
    pub asset: String,
    /// Light components baked on each authored entity.
    pub entities: std::collections::BTreeMap<String, Vec<BakedLight>>,
}

/// Identifies one light on an entity that can carry several kinds.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BakedLight {
    /// Directional light.
    Directional,
    /// Point light.
    Point,
    /// Spot light.
    Spot,
    /// Rectangular area light.
    Area,
}

/// The side of a surface whose light a lightmap holds. One map serves both faces of a
/// triangle, so the author picks the side that is seen.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LightmapSide {
    /// The side the mesh's normals point to, or the winding's front without normals.
    #[default]
    Front,
    /// The opposite side, for example the inside of a room whose normals point out.
    Back,
}

impl Default for LightmapStatic {
    fn default() -> Self {
        Self {
            version: 1,
            density: 1.0,
            receive: true,
            side: LightmapSide::Front,
            bake: LightBake::Indirect,
        }
    }
}

impl LightmapStatic {
    /// Checks the version and that the density is in range.
    ///
    /// # Errors
    /// Returns `lightmap_static.invalid` when the version is not 1, or the density is out of
    /// range or not finite.
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 || !DENSITY_RANGE.contains(&self.density) {
            return Err(Error::new(
                "lightmap_static.invalid",
                "LightmapStatic needs version 1 and a finite density 0.01..100",
            ));
        }
        Ok(())
    }

    /// Whether every field that describes a mesh has its default.
    pub(crate) fn has_mesh_defaults(&self) -> bool {
        let Self {
            version: _,
            bake: _,
            density,
            receive,
            side,
        } = self;
        let default = Self::default();
        *density == default.density && *receive == default.receive && *side == default.side
    }
}
