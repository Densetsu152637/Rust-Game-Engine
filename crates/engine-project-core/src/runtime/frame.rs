//! Kernel: the frame types that extraction fills and renderers read. Imports only
//! core-layer modules (`scripts/ci/check-project-layers.sh`).
use crate::{
    content::{Mesh, Texture},
    schema::Camera2D,
};
use std::sync::Arc;

/// Coordinate space of a draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawSpace {
    /// World space.
    World,
    /// Screen space.
    Ui,
}
/// How a draw blends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendMode {
    /// No blending.
    Opaque,
    /// Straight alpha blending.
    StraightAlpha,
}
/// Fixed-function state of a draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawState {
    /// Blend mode.
    pub blend: BlendMode,
    /// Whether depth is tested.
    pub depth_test: bool,
    /// Whether depth is written.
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

/// One 2D draw.
#[derive(Clone, Debug)]
pub struct Draw {
    /// Draw ID.
    pub id: String,
    /// Mesh geometry.
    pub mesh: Arc<Mesh>,
    /// Texture, if any.
    pub texture: Option<Arc<Texture>>,
    /// Sorting layer.
    pub layer: i32,
    /// Coordinate space.
    pub space: DrawSpace,
    /// Clip rectangle.
    pub clip: Option<[f32; 4]>,
    /// Blend and depth state.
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
/// The 2D frame to draw.
#[derive(Clone, Debug)]
pub struct RenderFrame {
    /// The camera.
    pub camera: Camera2D,
    /// The draws.
    pub draws: Vec<Draw>,
}
