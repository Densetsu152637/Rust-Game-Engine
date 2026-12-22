//! World-building feature `water`: oceans, lakes and rivers from `engine.WaterBody` over the
//! `engine-water` model, buoyancy for `engine.Buoyancy` bodies, a per-tick water clock, CPU
//! fallback surface meshes and the render set the GPU feature (`engine-world-render`,
//! `world.water`) draws. See docs/world-water.md.
//!
//! Render path rule (as for terrain): a water body draws through the GPU feature when its
//! `render_mode` is `gpu`, or `auto` while the [`WaterGpuRenderer`] marker resource exists
//! (inserted by `engine_world_render::install`); otherwise it spawns one CPU surface mesh entity
//! (`MeshRenderer` + `GeometryOverride` + a transparent `MeshMaterial`). A body is never on
//! both paths: GPU-path bodies have no mesh entity and CPU-path bodies are not in
//! [`WaterRenderSet`].
use crate::Result;
use bevy_ecs::prelude::*;
use engine_core::EngineApp;
use engine_project_core::world::water::component;

mod request;
mod service;

pub use engine_project_core::world::water::{
    BUOYANCY, BuoyancyComponent, MAX_BUOYANCY_POINTS, WATER_BODY, WaterBodyComponent, WaterKind,
    WaterRenderMode, WaterShoreline, WaveModel, WaveSettings, component_descriptors,
    validate_scene,
};
#[doc(hidden)]
pub use request::sample_world;
pub use request::{SampleReport, SampledBody, SampledFog, SampledPoint};
pub use service::{
    BuoyancyStatus, MAX_BUOYANT_BODIES, MAX_WATER_BODIES, UnderwaterView, WaterClock,
    WaterGpuRenderer, WaterMesh, WaterQuery, WaterRenderItem, WaterRenderSet, WaterStatus, Waters,
    buoyancy_status, failure, grid_point, status, step_water, surface, underwater_at,
    update_water_render, water_at, water_at_filtered,
};

/// Registers the typed ECS adapters for `engine.WaterBody` and `engine.Buoyancy`.
///
/// # Errors
///
/// `component.schema.invalid` when the app has no project, a component is undeclared or has
/// another version or storage mode in the project, or an adapter for it is already registered.
pub fn register_components(app: &mut EngineApp) -> Result<()> {
    crate::register_component::<WaterBodyComponent>(app, WATER_BODY, 1)?;
    crate::register_component::<BuoyancyComponent>(app, BUOYANCY, 1)
}
/// Installs the water service, clock and an empty render set.
///
/// # Errors
///
/// Never fails; the `Result` matches the other world services.
pub fn install(world: &mut World) -> Result<()> {
    service::install(world);
    Ok(())
}
/// Advances the water clock, rebuilds changed bodies and applies buoyancy before physics.
///
/// # Errors
///
/// Never fails at present: see [`step_water`].
///
/// # Panics
///
/// The panics of [`step_water`].
pub fn pre_simulation(world: &mut World, dt: f32) -> Result<()> {
    step_water(world, dt)
}
/// Rebuilds CPU surface meshes, publishes GPU-path bodies and the camera's underwater state.
///
/// # Errors
///
/// Never fails at present: see [`update_water_render`].
///
/// # Panics
///
/// The panics of [`update_water_render`].
pub fn post_transforms(world: &mut World, _dt: f32) -> Result<()> {
    update_water_render(world)
}
