//! Bounded telemetry of the streaming systems.
use bevy_ecs::prelude::*;
use serde::Serialize;
use std::collections::BTreeMap;

/// Most partitions that stream at once in one world.
pub const MAX_PARTITIONS: usize = 16;
/// Longest list of loaded cell names in a status.
pub const MAX_LISTED_CELLS: usize = 64;
/// Most diagnostics kept per partition (newest last).
pub const MAX_DIAGNOSTICS: usize = 16;
/// Longest diagnostic message in characters.
pub const MAX_DIAGNOSTIC_CHARS: usize = 240;

/// A named data layer and whether it is enabled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LayerStatus {
    /// Layer name.
    pub name: String,
    /// Whether its cells may stream in.
    pub enabled: bool,
}

/// What one partition did, as of the end of the last `pre_simulation`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PartitionStatus {
    /// Asset id of the partition manifest.
    pub manifest: String,
    /// Cells in the manifest.
    pub cells: usize,
    /// Cells that are not loaded.
    pub unloaded: usize,
    /// Cells being loaded.
    pub loading: usize,
    /// Cells whose content is in the world.
    pub loaded: usize,
    /// Cells being unloaded.
    pub unloading: usize,
    /// Cells pinned by the native API.
    pub pinned: usize,
    /// Background reads that have not been applied yet (running or waiting for the budget).
    pub in_flight: usize,
    /// Entities owned by loaded cells.
    pub loaded_entities: usize,
    /// Visible HLOD proxies.
    pub proxies: usize,
    /// Streaming sources in the last tick.
    pub sources: usize,
    /// Cells that started loading in the last tick.
    pub started_last_tick: usize,
    /// Cells applied to the world in the last tick, and their cell-file bytes.
    pub applied_last_tick: usize,
    /// Cell-file bytes applied in the last tick.
    pub bytes_last_tick: u64,
    /// Cells loaded since the partition opened.
    pub total_loaded: u64,
    /// Cells unloaded since the partition opened.
    pub total_unloaded: u64,
    /// Cell loads that failed since the partition opened.
    pub total_failed: u64,
    /// Proxy mesh files read from disk so far (cache hits do not count).
    pub proxy_mesh_reads: u64,
    /// The named data layers.
    pub layers: Vec<LayerStatus>,
    /// Names (`x_y_z` or `x_y_z@layer`) of loaded cells, at most [`MAX_LISTED_CELLS`].
    pub loaded_cells: Vec<String>,
    /// The last [`MAX_DIAGNOSTICS`] problems, oldest first.
    pub diagnostics: Vec<String>,
}

/// Status of every partition keyed by the partition entity's authored id. A world-global
/// resource, always present; empty without partitions.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize)]
pub struct StreamingStatus(pub BTreeMap<String, PartitionStatus>);

/// State of one cell, for the native query API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellInfo {
    /// Cell coordinate in the manifest grid.
    pub key: [i32; 3],
    /// Data layer, `""` for the default layer.
    pub layer: String,
    /// Where the cell is in its load cycle.
    pub state: engine_streaming::CellState,
    /// Whether the native API keeps it loaded.
    pub pinned: bool,
    /// Entities the cell currently owns in the world.
    pub entities: usize,
    /// Whether its HLOD proxy is in the world.
    pub proxy_visible: bool,
}

pub(super) fn clip(message: String) -> String {
    if message.chars().count() <= MAX_DIAGNOSTIC_CHARS {
        message
    } else {
        let mut cut: String = message.chars().take(MAX_DIAGNOSTIC_CHARS - 1).collect();
        cut.push('…');
        cut
    }
}
