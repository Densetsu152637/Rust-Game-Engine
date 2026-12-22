//! The authored large-world coordinate components.
#[doc(hidden)]
pub mod component;

pub use component::{
    ABSOLUTE_POSITION_NAME, AbsolutePosition, LARGE_WORLD_NAME, LargeWorld, MAX_ABSOLUTE,
    SNAP_VALUES, THRESHOLD_RANGE, component_descriptors, validate_scene,
};
