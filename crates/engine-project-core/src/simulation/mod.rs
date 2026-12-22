//! Document half of the simulation: authored components, clips, navmeshes and descriptors.
#[doc(hidden)]
pub mod clip;
#[doc(hidden)]
pub mod descriptors;
#[doc(hidden)]
pub mod errors;
#[doc(hidden)]
pub mod imported;
#[doc(hidden)]
pub mod navmesh;
pub mod physics;
#[doc(hidden)]
pub mod types;

pub use clip::{
    ClipDocument, ClipTrack, Event, RotationChannel, Sampling, VectorChannel, load_clip,
};
pub use descriptors::component_descriptors;
pub use imported::{imported_clip, imported_skeleton, skin_palette};
pub use navmesh::*;
pub use types::*;
