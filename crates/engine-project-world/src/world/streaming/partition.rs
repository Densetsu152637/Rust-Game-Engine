//! The runtime side of a partition: sources, scheduling, background reads, applying cells to
//! the world, unloading and HLOD proxies. Origin rebasing is owned by `world::coordinates`:
//! it shifts the cell roots and proxies like every other root entity, so this module only
//! reads `WorldOrigin` when it converts between absolute and local positions.
mod decode;
mod handoff;
mod load;
mod proxy;
mod reconcile;
mod tick;
mod workers;

use super::component::{WorldPartition, load_manifest};
use super::status::{
    CellInfo, LayerStatus, MAX_DIAGNOSTICS, MAX_LISTED_CELLS, PartitionStatus, clip,
};
use crate::content::Mesh;
use crate::runtime::{ProjectResource, RuntimeLog};
use crate::world::coordinates::WorldOrigin;
use crate::{Error, Result};
use bevy_ecs::prelude::*;
use engine_streaming::{CellId, CellKey, CellState, Layer, Limits, Streamer};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

pub(super) use load::force_load;
pub use proxy::{ProxyCache, ProxyCacheStats};
pub(super) use tick::{emit, run, with_runtime};

/// Event raised when a cell's content has been spawned. Payload: `partition`, `cell`, `layer`,
/// `entities`.
pub const EVENT_CELL_LOADED: &str = "streaming.cell_loaded";
/// Event raised when a cell's content has been despawned. Same payload.
pub const EVENT_CELL_UNLOADED: &str = "streaming.cell_unloaded";
/// Event raised when reading or applying a cell failed. Payload adds `error`.
pub const EVENT_CELL_FAILED: &str = "streaming.cell_failed";

/// Marks entities that belong to a streamed cell (content and HLOD proxies).
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct StreamedCell {
    /// Authored id of the partition entity.
    pub partition: String,
    /// Cell coordinate in the manifest grid.
    pub key: [i32; 3],
    /// Data layer of the cell, `""` for the default layer.
    pub layer: String,
    /// `true` for the HLOD proxy entity, `false` for cell content.
    pub proxy: bool,
}

/// All streaming state of a world.
#[derive(Resource, Default)]
pub struct StreamingRuntime {
    pub(super) partitions: BTreeMap<String, Partition>,
    /// Partitions that could not be opened: their entity and manifest, retried when either
    /// changes.
    broken: BTreeMap<String, (Entity, String)>,
    errors: BTreeMap<String, String>,
    readers: workers::Readers,
}

impl StreamingRuntime {
    /// Invalidate outstanding loads and wait up to five seconds for this world's reads.
    ///
    /// # Errors
    /// Returns `streaming.shutdown` if I/O has yet to drain after five seconds.
    pub fn shutdown(&mut self) -> Result<()> {
        self.partitions.clear();
        self.broken.clear();
        self.errors.clear();
        std::mem::take(&mut self.readers).shutdown()
    }
}

struct CellRt {
    file: String,
    hlod: Option<engine_streaming::HlodProxy>,
    layer: String,
    name: String,
    spawned: Vec<(String, Entity)>,
}

#[derive(Default)]
struct Stats {
    started: usize,
    applied: usize,
    bytes: u64,
    total_loaded: u64,
    total_unloaded: u64,
    total_failed: u64,
    proxy_mesh_reads: u64,
}

pub(super) struct Partition {
    id: String,
    pub(super) entity: Entity,
    pub(super) manifest_id: String,
    streamer: Streamer,
    cells: BTreeMap<CellId, CellRt>,
    running: BTreeMap<CellId, workers::Job>,
    proxies: BTreeMap<CellId, (String, Entity, usize)>,
    handoffs: BTreeMap<CellId, Vec<(String, Entity)>>,
    failed_levels: BTreeSet<(CellId, usize)>,
    has_levels: bool,
    proxy_views: Vec<engine_streaming::ProxyView>,
    bad_proxies: BTreeSet<CellId>,
    /// Proxy meshes by file with the clock value of their last use (LRU).
    mesh_cache: BTreeMap<String, (Arc<Mesh>, u64)>,
    mesh_clock: u64,
    stats: Stats,
    sources: usize,
    diagnostics: VecDeque<String>,
}

fn cell_name(key: CellKey, layer: &str) -> String {
    let [x, y, z] = key.0;
    if layer.is_empty() {
        format!("{x}_{y}_{z}")
    } else {
        format!("{x}_{y}_{z}@{layer}")
    }
}

fn limits(component: &WorldPartition) -> Limits {
    Limits {
        cells_per_tick: component.loads_per_tick as usize,
        bytes_per_tick: if component.bytes_per_tick == 0 {
            u64::MAX
        } else {
            component.bytes_per_tick
        },
        max_in_flight: component.max_in_flight as usize,
        max_loaded: component.max_loaded_cells as usize,
    }
}

fn origin_of(world: &World) -> [f64; 3] {
    world
        .get_resource::<WorldOrigin>()
        .map_or([0.0; 3], |o| o.offset)
}

impl Partition {
    fn open(world: &World, id: &str, entity: Entity, component: &WorldPartition) -> Result<Self> {
        component.check()?;
        let project = world.resource::<ProjectResource>().0.clone();
        let manifest = load_manifest(&project, &component.manifest)?;
        let invalid = |e: String| Error::new("streaming.manifest.invalid", e);
        let grid = manifest.grid().map_err(|e| invalid(e.0))?;
        let mut streamer = Streamer::new(grid, limits(component));
        let mut cells = BTreeMap::new();
        for cell in &manifest.cells {
            let layer = streamer.layer(&cell.layer).map_err(|e| invalid(e.0))?;
            let cell_id = CellId {
                key: cell.key,
                layer,
            };
            streamer
                .add_cell(cell_id, cell.bytes.max(1))
                .map_err(|e| invalid(e.0))?;
            cells.insert(
                cell_id,
                CellRt {
                    file: cell.file.clone(),
                    hlod: cell.hlod.clone(),
                    layer: cell.layer.clone(),
                    name: cell_name(cell.key, &cell.layer),
                    spawned: Vec::new(),
                },
            );
        }
        Ok(Self {
            id: id.to_owned(),
            entity,
            manifest_id: component.manifest.clone(),
            streamer,
            cells,
            running: BTreeMap::new(),
            proxies: BTreeMap::new(),
            handoffs: BTreeMap::new(),
            failed_levels: BTreeSet::new(),
            proxy_views: Vec::new(),
            has_levels: manifest
                .cells
                .iter()
                .any(|cell| cell.hlod.as_ref().is_some_and(|h| !h.levels.is_empty())),
            bad_proxies: BTreeSet::new(),
            mesh_cache: BTreeMap::new(),
            mesh_clock: 0,
            stats: Stats::default(),
            sources: 0,
            diagnostics: VecDeque::new(),
        })
    }

    fn note(&mut self, world: &mut World, message: String) {
        let message = clip(message);
        world
            .resource_mut::<RuntimeLog>()
            .0
            .push(format!("streaming {}: {message}", self.id));
        if self.diagnostics.len() >= MAX_DIAGNOSTICS {
            self.diagnostics.pop_front();
        }
        self.diagnostics.push_back(message);
    }

    /// Resolves a cell by key and layer name.
    pub(super) fn resolve(&self, key: [i32; 3], layer: &str) -> Option<CellId> {
        let layer = self.streamer.layer_by_name(layer)?;
        let id = CellId {
            key: CellKey(key),
            layer,
        };
        self.streamer.state(id).map(|_| id)
    }

    pub(super) fn state(&self, key: [i32; 3], layer: &str) -> Option<CellState> {
        self.resolve(key, layer)
            .and_then(|id| self.streamer.state(id))
    }

    pub(super) fn infos(&self) -> Vec<CellInfo> {
        self.cells
            .iter()
            .map(|(id, cell)| CellInfo {
                key: id.key.0,
                layer: cell.layer.clone(),
                state: self.streamer.state(*id).unwrap_or(CellState::Unloaded),
                pinned: self.streamer.is_pinned(*id),
                entities: cell.spawned.len(),
                proxy_visible: self.proxies.contains_key(id) || self.handoffs.contains_key(id),
            })
            .collect()
    }

    pub(super) fn pin(&mut self, id: CellId, pinned: bool) -> Result<()> {
        let result = if pinned {
            self.streamer.pin(id)
        } else {
            self.streamer.unpin(id)
        };
        result.map_err(|e| Error::new("streaming.cell.unknown", e.0))
    }

    pub(super) fn cell_label(&self, id: CellId) -> String {
        self.cells
            .get(&id)
            .map(|c| c.name.clone())
            .unwrap_or_default()
    }

    fn status(&self) -> PartitionStatus {
        let counts = self.streamer.counts();
        let mut loaded_cells = Vec::new();
        let mut loaded_entities = 0;
        for id in self.streamer.loaded_cells() {
            if let Some(cell) = self.cells.get(&id) {
                loaded_entities += cell.spawned.len();
                if loaded_cells.len() < MAX_LISTED_CELLS {
                    loaded_cells.push(cell.name.clone());
                }
            }
        }
        PartitionStatus {
            manifest: self.manifest_id.clone(),
            cells: self.streamer.cell_count(),
            unloaded: counts.unloaded,
            loading: counts.loading,
            loaded: counts.loaded,
            unloading: counts.unloading,
            pinned: counts.pinned,
            in_flight: self.running.len(),
            loaded_entities,
            proxies: self.proxies.len() + self.handoffs.len(),
            sources: self.sources,
            started_last_tick: self.stats.started,
            applied_last_tick: self.stats.applied,
            bytes_last_tick: self.stats.bytes,
            total_loaded: self.stats.total_loaded,
            total_unloaded: self.stats.total_unloaded,
            total_failed: self.stats.total_failed,
            proxy_mesh_reads: self.stats.proxy_mesh_reads,
            layers: self
                .streamer
                .layers()
                .filter(|(layer, _, _)| *layer != Layer::DEFAULT)
                .map(|(_, name, enabled)| LayerStatus {
                    name: name.to_owned(),
                    enabled,
                })
                .collect(),
            loaded_cells,
            diagnostics: self.diagnostics.iter().cloned().collect(),
        }
    }
}
