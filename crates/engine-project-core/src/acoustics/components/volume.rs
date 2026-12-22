//! `engine.AcousticVolume` and the enums it is authored with.

use super::{VOLUME, component_invalid, finite_in, identifier};
use crate::Result;
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};

/// Shape of an [`AcousticVolume`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeShape {
    /// An axis-aligned box of `half_extents`.
    #[default]
    Box,
    /// The mesh asset named by `mesh`.
    Mesh,
}
/// Whether a volume is filled or hollow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeKind {
    /// A solid obstacle.
    Solid,
    /// A room shell.
    #[default]
    Room,
}
/// The space a volume is authored in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Space {
    /// The 3D world.
    #[default]
    World,
    /// The 2D world, mapped through the proxy.
    Proxy2d,
}
/// Whether a volume moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mobility {
    /// Does not move.
    #[default]
    Static,
    /// Moves.
    Dynamic,
}
impl From<Mobility> for engine_acoustics::Mobility {
    fn from(value: Mobility) -> Self {
        match value {
            Mobility::Static => Self::Static,
            Mobility::Dynamic => Self::Dynamic,
        }
    }
}
/// Face names for `open_faces`, in the bit order of `VolumeKind::Room`.
pub const FACES: [&str; 6] = ["-x", "+x", "-y", "+y", "-z", "+z"];

/// `engine.AcousticVolume`: an acoustic-only solid or room shell.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AcousticVolume {
    /// Shape of the volume.
    pub shape: VolumeShape,
    /// Half size on each axis (0.001 to 100000).
    pub half_extents: [f32; 3],
    /// Mesh asset for `shape: "mesh"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh: Option<String>,
    /// Solid obstacle or room shell.
    pub kind: VolumeKind,
    /// Faces of a room left open, named as in [`FACES`].
    pub open_faces: Vec<String>,
    /// Space the volume is authored in.
    pub space: Space,
    /// Whether the volume moves.
    pub mobility: Mobility,
}
impl Default for AcousticVolume {
    fn default() -> Self {
        Self {
            shape: VolumeShape::Box,
            half_extents: [1.0; 3],
            mesh: None,
            kind: VolumeKind::Room,
            open_faces: vec![],
            space: Space::World,
            mobility: Mobility::Static,
        }
    }
}
impl AcousticVolume {
    /// Checks the extents, mesh reference, open faces and proxy restrictions.
    ///
    /// # Errors
    /// Returns `acoustics.component.invalid` when an extent is out of range, `mesh` does not match
    /// the shape, `open_faces` is invalid or on a solid volume, or a `proxy2d` volume is not a
    /// static solid box.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(component_invalid(VOLUME, m));
        if self
            .half_extents
            .iter()
            .any(|v| !finite_in(*v, 0.001, 100_000.0))
        {
            return bad("half_extents must be 0.001-100000");
        }
        if (self.shape == VolumeShape::Mesh) != self.mesh.is_some()
            || self.mesh.as_deref().is_some_and(|m| !identifier(m))
        {
            return bad("mesh is required exactly when shape is \"mesh\"");
        }
        if self.open_faces.len() > 6
            || self.open_faces.iter().any(|f| !FACES.contains(&f.as_str()))
            || (1..self.open_faces.len())
                .any(|i| self.open_faces[..i].contains(&self.open_faces[i]))
        {
            return bad("open_faces lists distinct faces from -x, +x, -y, +y, -z, +z");
        }
        if !self.open_faces.is_empty() && self.kind != VolumeKind::Room {
            return bad("open_faces applies to room volumes only");
        }
        if self.space == Space::Proxy2d
            && (self.shape != VolumeShape::Box
                || self.kind != VolumeKind::Solid
                || self.mobility != Mobility::Static)
        {
            return bad("proxy2d volumes are static solid boxes (a 2D footprint)");
        }
        Ok(())
    }
    /// `open_faces` as the bit mask of `engine_acoustics::VolumeKind::Room`.
    pub fn open_mask(&self) -> u8 {
        self.open_faces
            .iter()
            .filter_map(|f| FACES.iter().position(|n| n == f))
            .fold(0, |mask, bit| mask | 1 << bit)
    }
}
