//! The runtime kernel: the resources, frame types, spawning and script registry that the
//! project areas share with the runtime. `engine_project::runtime` owns the runtime itself.
#[doc(hidden)]
pub mod frame;
#[doc(hidden)]
pub mod resources;
#[doc(hidden)]
pub mod script_registry;
#[doc(hidden)]
pub mod spawn;

pub use frame::{BlendMode, Draw, DrawMotion, DrawSpace, DrawState, RenderFrame, snap_to_pixels};
pub use resources::*;
pub use script_registry::{
    NativeScript, ScriptFactory, ScriptRegistry, register_script, spawn_owned,
};
#[doc(hidden)]
pub use spawn::{collision_from_scene, spawn};
