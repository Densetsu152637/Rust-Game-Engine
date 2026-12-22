//! World-building feature `tilemap`: the `engine.Tilemap` component, per-chunk render entities
//! drawn through the 2D sprite path, generated 2D colliders and the native painting API.
//! See `docs/world-tilemap.md`. The data model lives in the `engine-tilemap` crate.
use crate::Result;
use bevy_ecs::prelude::*;
use engine_core::EngineApp;
use engine_project_core::world::tilemap::{assets, component};

mod service;

pub use engine_project_core::world::tilemap::{
    TileChunkRender, TilemapCollision, TilemapComponent, TilemapGenerated, component_descriptors,
    load_tilemap, load_tileset, texture_size, validate_scene,
};
pub use service::{
    LoadedTileset, MAX_COLLIDERS, TileHit, TilemapStatus, Tilemaps, cell_to_world, erase,
    export_document, failure, fill_rect, flood_fill, paint, regenerate_collision, status,
    store_inline, sync_tilemaps, tile_at_world, with_tilemap, world_to_cell,
};

/// Registers the typed ECS adapter for `engine.Tilemap`.
///
/// # Errors
///
/// `component.schema.invalid` when the app has no project, a component is undeclared or has
/// another version or storage mode in the project, or an adapter for it is already registered.
pub fn register_components(app: &mut EngineApp) -> Result<()> {
    crate::register_component::<TilemapComponent>(app, "engine.Tilemap", 1)
}
/// Installs the runtime tilemap service.
///
/// # Errors
///
/// Never fails; the `Result` matches the other world services.
pub fn install(world: &mut World) -> Result<()> {
    service::install(world);
    Ok(())
}
/// Builds render chunks and colliders before the simulation step so scripts' edits of this
/// tick are visible to physics and to the next render extraction.
///
/// # Errors
///
/// Never fails at present: see [`sync_tilemaps`].
///
/// # Panics
///
/// The panics of [`sync_tilemaps`].
pub fn pre_simulation(world: &mut World, _dt: f32) -> Result<()> {
    sync_tilemaps(world)
}
/// Nothing to do after transforms: generated entities are children of the tilemap entity.
///
/// # Errors
///
/// Never fails; the `Result` matches the other world services.
pub fn post_transforms(_world: &mut World, _dt: f32) -> Result<()> {
    Ok(())
}
