//! Document half of the AI components, their descriptors and scene checks.
#[doc(hidden)]
pub mod component;
#[doc(hidden)]
pub mod document;
pub mod env_query;
pub mod perception;
pub mod smart_object;
pub mod state_tree;

pub use component::{
    BEHAVIOR_TREE_AGENT, BehaviorTreeAgent, MAX_OVERRIDES, descriptor, validate_behavior_trees,
};
pub use document::{descriptors, validate_scene};
