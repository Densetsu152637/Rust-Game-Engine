//! The authored `engine.Foliage` component and its assets.
#[doc(hidden)]
pub mod assets;
#[doc(hidden)]
pub mod component;

pub use assets::{Loaded, LoadedType, load_foliage, mapped};
pub use component::{
    COMPONENT_NAME, FoliageCluster, FoliageComponent, FoliageCulling, FoliageGenerated,
    FoliageMode, FoliageRenderMode, component_descriptors, validate_scene,
};
