//! The authored `engine.PcgVolume` component and its graph asset.
#[doc(hidden)]
pub mod component;

pub use component::{
    COMPONENT_NAME, PcgMode, PcgVolume, component_descriptors, load_graph, validate_scene,
};
