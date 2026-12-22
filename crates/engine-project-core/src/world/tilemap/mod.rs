//! The authored `engine.Tilemap` component, its assets and scene check.
#[doc(hidden)]
pub mod assets;
#[doc(hidden)]
pub mod component;
#[doc(hidden)]
pub mod validate;

pub use assets::{load_tilemap, load_tileset, texture_size};
pub use component::{
    TileChunkRender, TilemapCollision, TilemapComponent, TilemapGenerated, component_descriptors,
};
pub use validate::validate_scene;
