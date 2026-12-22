//! The authored level-streaming components and the partition manifest.
#[doc(hidden)]
pub mod component;

pub use component::{
    DataLayer, DataLayerSetting, LAYER_NAME, MANIFEST_KIND, PARTITION_NAME, SOURCE_NAME,
    StreamingSource, WorldPartition, component_descriptors, load_manifest, validate_scene,
};
