//! World building: the runtime half from `engine-project-world` and the authored half from
//! `engine-project-core`, by name, plus the scene run of [`water`] that needs a `Runtime`.
pub mod water;

pub use engine_project_world::world::{
    component_descriptors, coordinates, foliage, install, pcg, post_transforms, pre_simulation,
    register_components, streaming, terrain, tilemap,
};
