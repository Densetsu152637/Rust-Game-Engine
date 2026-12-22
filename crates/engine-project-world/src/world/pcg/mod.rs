//! Procedural content generation in scenes: the `engine.PcgVolume` component.
//!
//! A volume names a `pcg` graph asset (see `engine-pcg`), a seed and a box. While the runtime
//! runs, a volume whose authored values changed since its last generation (including a bumped
//! `regenerate` counter) is regenerated: the graph executes against a [`PcgSurfaceRegistry`]
//! surface, the previous output is despawned and the new instances are spawned as ordinary
//! scene entities with deterministic ids `pcg:<volume id>:<n>`.
//!
//! The volume's position (its world translation plus `center`) places the box; rotation and
//! scale do not affect generation. Noise is sampled at [`WorldOrigin`] `offset + local`, so
//! rebasing the origin does not change the generated world.
//!
//! [`WorldOrigin`]: super::coordinates::WorldOrigin
mod generate;
mod surfaces;

use crate::Result;
use bevy_ecs::prelude::*;
use engine_core::EngineApp;
use engine_project_core::world::pcg::component;

pub use engine_project_core::world::pcg::{
    COMPONENT_NAME, PcgMode, PcgVolume, component_descriptors, load_graph, validate_scene,
};
pub use generate::{PcgReport, PcgState, PcgStatus, instance_entities};
pub use surfaces::{PcgNodes, PcgSurfaceRegistry};

/// Registers the typed ECS adapter for `engine.PcgVolume`.
///
/// # Errors
///
/// `component.schema.invalid` when the app has no project, a component is undeclared or has
/// another version or storage mode in the project, or an adapter for it is already registered.
pub fn register_components(app: &mut EngineApp) -> Result<()> {
    crate::register_component::<PcgVolume>(app, COMPONENT_NAME, 1)
}
/// Installs the surface and node registries and the generation bookkeeping.
///
/// # Errors
///
/// Never fails; the `Result` matches the other world services.
pub fn install(world: &mut World) -> Result<()> {
    world.init_resource::<PcgSurfaceRegistry>();
    world.init_resource::<PcgNodes>();
    world.init_resource::<PcgStatus>();
    world.init_resource::<generate::PcgOwned>();
    Ok(())
}
/// Regenerates changed volumes and removes the output of vanished ones.
///
/// # Errors
///
/// Never fails; a failed generation is reported in [`PcgStatus`].
///
/// # Panics
///
/// When [`install`] did not run on `world`, or a volume is generated or swept without the
/// project, entity lookup and runtime log resources of a runtime.
pub fn pre_simulation(world: &mut World, _dt: f32) -> Result<()> {
    generate::run(world);
    Ok(())
}
/// Does nothing: generation happens before the simulation step.
///
/// # Errors
///
/// Never fails; the `Result` matches the other world services.
pub fn post_transforms(_world: &mut World, _dt: f32) -> Result<()> {
    Ok(())
}
