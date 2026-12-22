//! The authored `engine.Terrain` component and its assets.
#[doc(hidden)]
pub mod assets;
#[doc(hidden)]
pub mod component;

pub use assets::{load_terrain, mapped};
pub use component::{
    COMPONENT_NAME, TerrainChunk, TerrainColliderTile, TerrainCollision, TerrainComponent,
    TerrainGenerated, TerrainMaterial, TerrainRenderMode, component_descriptors, validate_scene,
};
