//! Level streaming / world partition: the `engine.WorldPartition` component, streaming
//! sources, data layers, asynchronous cell loading and HLOD proxies.
//!
//! A partition names a `partition` manifest asset (see `engine-streaming`) that lists cells; each
//! cell's content is an ordinary scene document. Every tick, in [`pre_simulation`], the cell
//! scheduler decides which cells to load or unload for the current sources (cameras and
//! `engine.StreamingSource` entities), cell files are read on background threads and finished
//! cells are spawned on the main thread within the per-tick budget. Unloading despawns exactly
//! the entities the cell spawned. Positions are handled in f64 absolute space via
//! [`WorldOrigin`](super::coordinates::WorldOrigin), so cells may be any distance from the
//! origin; rebasing the origin keeps streamed content in place because the coordinates service
//! shifts cell roots and proxies with every other root entity.
//!
//! See `docs/streaming.md`.
mod api;
mod partition;
mod status;

use crate::Result;
use bevy_ecs::prelude::*;
use engine_core::EngineApp;
use engine_project_core::world::streaming::component;

pub use api::{
    cell_infos, cell_state, force_load_cell, layer_enabled, partition_status, release_cell,
    request_cell, set_layer_enabled, snapshot,
};
pub use engine_project_core::world::streaming::{
    DataLayer, DataLayerSetting, LAYER_NAME, MANIFEST_KIND, PARTITION_NAME, SOURCE_NAME,
    StreamingSource, WorldPartition, component_descriptors, load_manifest, validate_scene,
};
pub use engine_streaming::{CellKey, CellState, PartitionManifest};
pub use partition::{
    EVENT_CELL_FAILED, EVENT_CELL_LOADED, EVENT_CELL_UNLOADED, ProxyCache, ProxyCacheStats,
    StreamedCell, StreamingRuntime,
};
pub use status::{
    CellInfo, LayerStatus, MAX_DIAGNOSTICS, MAX_LISTED_CELLS, MAX_PARTITIONS, PartitionStatus,
    StreamingStatus,
};

/// Insert this resource to opt into indexed planning and up to four shared scene readers.
/// Removing it restores full scans and a single background reader for new submissions.
/// Synchronous partitions wait for admitted reads and defer on saturation.
#[derive(Resource)]
pub struct ParallelStreaming;

/// Registers the typed ECS adapters for `engine.WorldPartition`, `engine.StreamingSource` and
/// `engine.DataLayer`.
///
/// # Errors
///
/// `component.schema.invalid` when the app has no project, a component is undeclared or has
/// another version or storage mode in the project, or an adapter for it is already registered.
pub fn register_components(app: &mut EngineApp) -> Result<()> {
    crate::register_component::<WorldPartition>(app, PARTITION_NAME, 1)?;
    crate::register_component::<StreamingSource>(app, SOURCE_NAME, 1)?;
    crate::register_component::<DataLayer>(app, LAYER_NAME, 1)
}
/// Installs the streaming runtime and its status.
///
/// # Errors
///
/// Never fails; the `Result` matches the other world services.
pub fn install(world: &mut World) -> Result<()> {
    world.init_resource::<StreamingRuntime>();
    world.init_resource::<StreamingStatus>();
    Ok(())
}
/// Matches partitions to the world, loads and unloads cells for the current sources and updates
/// HLOD proxies.
///
/// # Errors
///
/// Never fails; failures are recorded in the partition's diagnostics.
///
/// # Panics
///
/// When [`install`] did not run on `world`, or a partition is opened or streamed without the
/// project, entity lookup and runtime log resources of a runtime.
pub fn pre_simulation(world: &mut World, _dt: f32) -> Result<()> {
    partition::run(world);
    Ok(())
}
/// Does nothing: streaming happens before the simulation step.
///
/// # Errors
///
/// Never fails; the `Result` matches the other world services.
pub fn post_transforms(_world: &mut World, _dt: f32) -> Result<()> {
    Ok(())
}
