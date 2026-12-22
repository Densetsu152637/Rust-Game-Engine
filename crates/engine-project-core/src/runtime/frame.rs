//! Kernel: the frame types that extraction fills and renderers read. Imports only
//! core-layer modules (`scripts/ci/check-project-layers.sh`).
use crate::{
    content::{Mesh, Texture},
    schema::Camera2D,
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawSpace {
    World,
    Ui,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendMode {
    Opaque,
    StraightAlpha,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawState {
    pub blend: BlendMode,
    pub depth_test: bool,
    pub depth_write: bool,
}
impl Default for DrawState {
    fn default() -> Self {
        Self {
            blend: BlendMode::StraightAlpha,
            depth_test: false,
            depth_write: false,
        }
    }
}
/// Round the X and Y of `position` to the pixel grid of `pixels_per_unit`; Z is
/// untouched. This is the one definition of pixel snapping: extraction snaps a
/// sprite's baked quad with it and a presenter snaps an interpolated position
/// with it, so both land on the same grid.
pub fn snap_to_pixels(mut position: [f32; 3], pixels_per_unit: f32) -> [f32; 3] {
    for v in &mut position[..2] {
        *v = (*v * pixels_per_unit).round() / pixels_per_unit;
    }
    position
}

/// Where a draw's entity stood at this tick, kept so a presenter can blend the
/// last two ticks. Present only on draws whose geometry is the entity's own
/// placement (sprites and meshes); UI draws never move.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawMotion {
    /// Entity position this tick, before any pixel snapping.
    pub position: [f32; 3],
    /// The mesh was baked at the pixel-snapped X/Y of `position` (a sprite
    /// under a pixel-snapping camera) rather than at `position` itself.
    pub pixel_snap: bool,
}
impl DrawMotion {
    /// The position the draw's mesh is baked at.
    pub fn baked_position(&self, pixels_per_unit: f32) -> [f32; 3] {
        if self.pixel_snap {
            snap_to_pixels(self.position, pixels_per_unit)
        } else {
            self.position
        }
    }
}

#[derive(Clone, Debug)]
pub struct Draw {
    pub id: String,
    pub mesh: Arc<Mesh>,
    pub texture: Option<Arc<Texture>>,
    pub layer: i32,
    pub space: DrawSpace,
    pub clip: Option<[f32; 4]>,
    pub state: DrawState,
    /// Entity placement for presentation-time interpolation, if the draw moves
    /// with an entity. Extraction fills it; renderers ignore it.
    pub motion: Option<DrawMotion>,
    /// Translation, in world units, applied to the mesh when it is drawn.
    /// Extraction leaves it zero (the mesh is already in world space); a
    /// presenter sets it to shift a draw without rebuilding or re-uploading its
    /// mesh. World-space draws only.
    pub offset: [f32; 3],
}
#[derive(Clone, Debug)]
pub struct RenderFrame {
    pub camera: Camera2D,
    pub draws: Vec<Draw>,
}
