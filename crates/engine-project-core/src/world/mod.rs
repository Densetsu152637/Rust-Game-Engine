//! Document half of the world building: authored components, assets and descriptors.
pub mod coordinates;
#[doc(hidden)]
pub mod descriptors;
pub mod foliage;
pub mod pcg;
pub mod streaming;
pub mod terrain;
pub mod tilemap;
pub mod water;

pub use descriptors::component_descriptors;
