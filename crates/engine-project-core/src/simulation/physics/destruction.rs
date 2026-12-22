//! The authored `engine.Destructible3D` component.
#[doc(hidden)]
pub mod component;

pub use component::{
    DebrisSettings, Destructible3D, DestructibleMesh, FracturePattern, RecyclePolicy, ThresholdMode,
};
