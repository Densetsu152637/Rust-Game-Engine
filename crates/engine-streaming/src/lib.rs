//! World-partition streaming core: a cell grid in absolute f64 coordinates, streaming sources
//! with load/unload hysteresis, a priority and budget scheduler, data layers and the partition
//! manifest format. Pure data and logic: no ECS, no I/O, no threads. See the crate README.
//!
//! ```
//! use engine_streaming::{CellId, CellKey, Grid, GridPlane, Layer, Limits, Source, Streamer};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut streamer = Streamer::new(Grid::new(100.0, GridPlane::Xz)?, Limits::default());
//! let cell = CellId { key: CellKey([0, 0, 0]), layer: Layer::DEFAULT };
//! streamer.add_cell(cell, 1024)?;
//! let camera = Source {
//!     position: [0.0; 3],
//!     priority: 0,
//!     load_radius: 50.0,
//!     unload_radius: 80.0,
//! };
//! assert_eq!(streamer.plan(&[camera]).start_loads, vec![cell]);
//! streamer.complete_load(cell)?;
//! # Ok(())
//! # }
//! ```
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
mod budget;
mod grid;
mod lod;
mod manifest;
mod scheduler;

pub use budget::TickBudget;
pub use grid::{CellKey, Grid, GridError, GridPlane, MAX_CELL_SIZE};
pub use lod::ProxyView;
pub use manifest::{
    HlodLevel, HlodProxy, MANIFEST_SCHEMA, MAX_CELLS, ManifestCell, ManifestError,
    PartitionManifest,
};
pub use scheduler::{
    CellId, CellState, Counts, Layer, Limits, MAX_AUTO_RETRIES, Plan, Rank, Source, StreamError,
    Streamer,
};

#[cfg(test)]
mod tests;
