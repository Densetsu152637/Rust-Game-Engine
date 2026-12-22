//! The authored `engine.StateTreeAgent` component.
#[doc(hidden)]
pub mod component;

pub use component::{
    INPUTS, MAX_OVERRIDES, STATE_TREE_AGENT, StateTreeAgent, descriptor, validate_scene,
};
