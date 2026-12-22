//! Runtime terrain service: loads terrain assets, keeps collider tiles, PCG surfaces, CPU
//! fallback chunk entities and the GPU render set in step with the heightfield, and exposes
//! the native editing and query API.
mod api;
mod chunks;
mod colliders;
mod render;
mod state;
mod surfaces;
mod sync;

pub use api::{
    export_asset, height_at_world, heightfield, navigation_input, paint_holes, paint_layer, sculpt,
    status, with_heightfield, world_to_local,
};
pub use render::update_terrain_render;
pub use state::{Terrains, failure};
pub use sync::sync_terrains;

use crate::Error;
use crate::content::Texture;
use bevy_ecs::prelude::*;
use engine_terrain::{Heightfield, LodSettings};
use std::sync::Arc;

/// Most `engine.Terrain` entities in one world.
pub const MAX_TERRAINS: usize = 16;
/// Most collider tiles per terrain.
pub const MAX_COLLIDER_TILES: usize = 1024;

fn invalid(code: &str, message: impl Into<String>) -> Error {
    Error::new(code, message)
}

/// Marker resource: a GPU terrain renderer (the `world.terrain` render feature of
/// `engine-world-render`) is installed. `render_mode: auto` terrains then skip the CPU chunk
/// entities and publish themselves in [`TerrainRenderSet`] instead.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TerrainGpuRenderer;

/// One splat layer as drawn: asset definition plus the component's overrides.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedLayer {
    pub name: String,
    pub tint: [f32; 4],
    pub uv_tiling: f32,
    pub texture: Option<String>,
    /// Decoded texture (GPU path only; `None` until needed or when the layer has none).
    pub image: Option<Arc<Texture>>,
}

/// A terrain the GPU feature draws this frame.
#[derive(Clone, Debug)]
pub struct TerrainRenderItem {
    pub owner: Entity,
    /// Authored id of the terrain entity.
    pub id: String,
    pub field: Arc<Heightfield>,
    pub lod: LodSettings,
    pub layers: Vec<ResolvedLayer>,
    pub world_from_local: [[f32; 4]; 4],
}

/// Terrains on the GPU path, rebuilt after transforms each tick. The render extraction copies
/// it into the render world; [`TerrainRenderItem::field`] is shared, not copied.
#[derive(Resource, Clone, Debug, Default)]
pub struct TerrainRenderSet {
    pub items: Vec<TerrainRenderItem>,
}

/// Snapshot of one terrain's runtime state.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainStatus {
    /// Samples `[columns, rows]`.
    pub samples: [u32; 2],
    /// Heightfield revision.
    pub revision: u64,
    /// Effective LOD levels.
    pub levels: u32,
    /// `cpu-mesh-chunks`, `gpu-feature` or `hidden`.
    pub render_path: &'static str,
    /// CPU path: selected nodes and per-level counts (finest first).
    pub nodes: usize,
    pub level_histogram: Vec<usize>,
    pub budget_limited: bool,
    /// CPU path: chunk entities, vertices and triangles.
    pub chunk_entities: usize,
    pub vertices: usize,
    pub triangles: usize,
    /// Collider tiles (heightfields), and how many of them have removed hole cells.
    pub colliders: usize,
    pub holed_colliders: usize,
    /// Registered `PcgSurfaceRegistry` name.
    pub surface: Option<String>,
    /// Why something did not happen (no GPU renderer for `render_mode: gpu`, surface name
    /// taken, ...).
    pub notes: Vec<String>,
}

pub(super) fn install(world: &mut World) {
    world.insert_resource(Terrains::default());
    world.insert_resource(TerrainRenderSet::default());
}
