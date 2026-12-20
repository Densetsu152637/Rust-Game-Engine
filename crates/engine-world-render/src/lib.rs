//! Render features for world building, one module per feature, drawn through the render
//! extension API (`engine-render-pipeline`): [`terrain`] (`world.terrain`, docs/terrain.md),
//! [`foliage`] (`world.foliage`, docs/world-foliage.md) and [`water`] (`world.water`,
//! `world.water.underwater`, docs/world-water.md).
//!
//! A host enables the terrain feature in two parts, both before the runner starts:
//!
//! ```
//! use engine_core::EngineApp;
//! use engine_render_pipeline::PipelineFeatures;
//! # fn main() -> engine_core::Result<()> {
//! let mut app = EngineApp::new();
//! // 1. Simulation side: extract terrain render data into the render world and mark the GPU
//! //    renderer as present, so `render_mode: auto` terrains stop spawning CPU chunk meshes.
//! engine_world_render::install(&mut app);
//! // 2. Renderer side: register the pipeline features.
//! let mut features = PipelineFeatures::default();
//! let status = engine_world_render::register(&mut features)?;
//! app.world_mut().insert_resource(features);
//! assert!(engine_world_render::installed(app.world()));
//! assert_eq!(status.get().views, 0);
//! # Ok(())
//! # }
//! ```
//!
//! [`enable`] does both and merges into an existing `PipelineFeatures` resource.
//!
//! Failures reach callers as `engine_core::Result`, which is `anyhow::Result` in a default
//! build and so matches the untyped result of the render extension API
//! (`engine_render_pipeline::PipelineFeature`) until `std-render-pipeline-errors` types
//! that trait; the crate's own failures are [`WorldRenderError`] values inside it.
//
// Step 6 lints of the per-crate standards procedure (docs/coding-standards.md). This crate
// is typed-result blocked on `std-render-pipeline-errors` (docs/plans/engine-roadmap.md):
// `PipelineFeature` returns an untyped result, so the feature impls here do not compile
// under `engine_typed_result`. Until then the migration marker of
// scripts/ci/check-typed-result.sh (a deny list that opens with `missing_docs`) stays out
// and `missing_docs` is listed last. Node `std-render-pipeline-lints` owns moving it
// first once the trait compiles under both aliases.
#![deny(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    missing_docs
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod error;
pub mod foliage;
pub mod terrain;
pub mod water;

pub use error::WorldRenderError;

use bevy_ecs::prelude::*;
use engine_core::{EngineApp, Result};
use engine_render_pipeline::PipelineFeatures;

/// Feature names registered by this crate.
pub mod names {
    /// The terrain colour pass (`Opaque` stage, after `engine.opaque`).
    pub const TERRAIN: &str = "world.terrain";
    /// Terrain normals into the normals target (`Prepass` stage, after
    /// `engine.prepass.normals`); runs only when another feature needs normals.
    pub const TERRAIN_NORMALS: &str = "world.terrain.normals";
    /// Terrain depth into allocated shared shadow tiles (`Shadow`, after `engine.shadows`).
    pub const TERRAIN_SHADOW: &str = "world.terrain.shadow";
    /// Terrain motion vectors (`Opaque` stage, after `world.terrain`); runs only when a
    /// feature or the host needs motion.
    pub const TERRAIN_MOTION: &str = "world.terrain.motion";
    /// Instanced foliage meshes and impostors with wind (`Opaque` stage, after `engine.opaque`).
    pub const FOLIAGE: &str = "world.foliage";
    /// Foliage depth into allocated shared shadow atlas tiles.
    pub const FOLIAGE_SHADOW: &str = "world.foliage.shadow";
    /// Water surfaces (`Transparent` stage, before `engine.transparent`).
    pub const WATER: &str = "world.water";
    /// Opt-in opaque depth from displaced water into shared shadow atlas tiles.
    pub const WATER_SHADOW: &str = "world.water.shadow";
    /// Underwater fog (`Transparent` stage, after `engine.transparent` and `world.water`).
    pub const WATER_UNDERWATER: &str = "world.water.underwater";
    /// The terrain module's features, in registration order.
    pub const TERRAIN_ALL: [&str; 4] = [TERRAIN_SHADOW, TERRAIN_NORMALS, TERRAIN, TERRAIN_MOTION];
    /// The water module's features, in registration order.
    pub const WATER_ALL: [&str; 3] = [WATER_SHADOW, WATER, WATER_UNDERWATER];
    /// Every feature [`crate::register`] registers.
    pub const ALL: [&str; 9] = [
        TERRAIN_SHADOW,
        TERRAIN_NORMALS,
        TERRAIN,
        TERRAIN_MOTION,
        FOLIAGE,
        FOLIAGE_SHADOW,
        WATER,
        WATER_SHADOW,
        WATER_UNDERWATER,
    ];
}

pub use terrain::{
    TerrainFeature, TerrainFeatures, TerrainInstance, TerrainMotionFeature, TerrainNormalsFeature,
    TerrainRenderStatus, TerrainRenderStatusHandle, TerrainShadowFeature, extract_terrain,
};

/// Registers every world feature (`world.terrain.shadow`, `world.terrain.normals`,
/// `world.terrain`, `world.terrain.motion`, `world.foliage`, `world.foliage.shadow`,
/// `world.water.shadow`, `world.water`, `world.water.underwater`); returns the terrain status
/// handle. Use [`register_all`] for every feature's handle.
///
/// ```
/// use engine_render_pipeline::PipelineFeatures;
/// # fn main() -> engine_core::Result<()> {
/// let mut features = PipelineFeatures::default();
/// engine_world_render::register(&mut features)?;
/// let names = features.0.names();
/// assert!(engine_world_render::names::ALL.iter().all(|n| names.contains(n)));
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Fails when `features` rejects a feature, for example because a feature of the same name
/// is already registered.
pub fn register(features: &mut PipelineFeatures) -> Result<TerrainRenderStatusHandle> {
    foliage::register(features)?;
    water::register(features)?;
    terrain::register(features)
}

/// [`register`] returning the status handle of every feature.
///
/// # Errors
///
/// Fails like [`register`].
pub fn register_all(features: &mut PipelineFeatures) -> Result<RenderStatusHandles> {
    let foliage = foliage::register(features)?;
    let water = water::register(features)?;
    let terrain = terrain::register(features)?;
    Ok(RenderStatusHandles {
        terrain,
        foliage,
        water,
    })
}

/// Status handles of the features [`register_all`] registered.
#[derive(Clone, Debug)]
pub struct RenderStatusHandles {
    /// What the terrain features drew.
    pub terrain: TerrainRenderStatusHandle,
    /// What the foliage features drew.
    pub foliage: foliage::FoliageRenderStatusHandle,
    /// What the water features drew.
    pub water: water::WaterRenderStatusHandle,
}

/// Adds the `Extract`-stage system copying `engine_project::world::terrain::TerrainRenderSet`
/// into the render world, and inserts the `TerrainGpuRenderer` marker so `auto` terrains use
/// the GPU path. Call once while configuring the app.
pub fn install(app: &mut EngineApp) {
    terrain::install(app);
    foliage::install(app);
    water::install(app);
}

/// [`register`] into the world's `PipelineFeatures` resource (created when missing), then
/// [`install`]. Use it when the game does not register other features itself. The GPU markers
/// are inserted only after registration succeeded, so a failed registration leaves the CPU
/// fallbacks drawing instead of silently turning them off.
///
/// # Errors
///
/// Fails like [`register`]; the features registered before the failure stay in the
/// resource and no GPU marker is inserted.
pub fn enable(app: &mut EngineApp) -> Result<TerrainRenderStatusHandle> {
    let world = app.world_mut();
    let mut features = world
        .remove_resource::<PipelineFeatures>()
        .unwrap_or_default();
    let status = register(&mut features);
    world.insert_resource(features);
    let status = status?;
    install(app);
    Ok(status)
}

/// Status handles of the modules [`register_missing`] registered (`None`: the module was
/// already registered, by the game or an earlier call).
#[derive(Clone, Debug, Default)]
pub struct MissingStatusHandles {
    /// What the terrain features drew, when this call registered them.
    pub terrain: Option<TerrainRenderStatusHandle>,
    /// What the foliage features drew, when this call registered them.
    pub foliage: Option<foliage::FoliageRenderStatusHandle>,
    /// What the water features drew, when this call registered them.
    pub water: Option<water::WaterRenderStatusHandle>,
}

/// Host default: registers each world module (terrain, foliage, water) none of whose feature
/// names `features` already contains. A module of which any feature is present (the game
/// registered it itself, perhaps differently) is left alone, so this merges with
/// game-supplied features without duplicate names and is idempotent.
///
/// # Errors
///
/// Fails when `features` rejects a feature of a module this call registers.
pub fn register_missing(features: &mut PipelineFeatures) -> Result<MissingStatusHandles> {
    let absent = |features: &PipelineFeatures, group: &[&str]| {
        let present = features.0.names();
        !group.iter().any(|name| present.contains(name))
    };
    let mut handles = MissingStatusHandles::default();
    if absent(features, &names::TERRAIN_ALL) {
        handles.terrain = Some(terrain::register(features)?);
    }
    if absent(features, &[names::FOLIAGE]) {
        handles.foliage = Some(foliage::register(features)?);
    }
    if absent(features, &names::WATER_ALL) {
        handles.water = Some(water::register(features)?);
    }
    Ok(handles)
}

/// Host default: [`install`] for each module whose GPU renderer marker
/// (`TerrainGpuRenderer`, `FoliageGpuRenderer`, `WaterGpuRenderer`) is missing, so a game's
/// own `install` is not repeated. Idempotent.
pub fn install_missing(app: &mut EngineApp) {
    use engine_project::world::{foliage::FoliageGpuRenderer, water::WaterGpuRenderer};
    if !installed(app.world()) {
        terrain::install(app);
    }
    if !app.world().contains_resource::<FoliageGpuRenderer>() {
        foliage::install(app);
    }
    if !app.world().contains_resource::<WaterGpuRenderer>() {
        water::install(app);
    }
}

/// Whether `world` has the terrain GPU renderer marker.
#[must_use]
pub fn installed(world: &World) -> bool {
    world.contains_resource::<engine_project::world::terrain::TerrainGpuRenderer>()
}
