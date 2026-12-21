//! Heightmap terrain data model (pure Rust, no GPU, ECS or file-system access).
//!
//! * [`Heightfield`]: bounded `f32` sample grid with spacing, triangulated and bilinear height
//!   sampling, normals, bounds, a per-cell holes mask, a splat map of up to eight normalized
//!   layer weights ([`Heightfield::layer_weight_at`]) and [`TerrainLayer`] definitions
//!   (texture id, tint, UV tiling).
//! * [`lod`]: CDLOD-style quadtree selection with per-level ranges, a node budget and
//!   per-vertex geomorphing that is crack-free across level boundaries.
//! * [`mesh`]: CPU chunk meshes of selected nodes (positions, normals, UVs, splat colours,
//!   hole triangles removed).
//! * [`brush`]: deterministic raise/lower, smooth, flatten, set-height, noise, splat and hole
//!   brushes returning the dirty region.
//! * [`asset`]: the versioned, validated, bounded binary `.terrain` file.
//! * [`collision`]: physics tiles (heightfields; hole cells are removed from the heightfield).
//! * [`navigation`]: the walkable, raster-aligned triangle soup for navmesh baking.
//!
//! See docs/terrain.md for the formats and how `engine-project` renders, collides and
//! edits terrain.
//!
//! ```
//! use engine_terrain::{Brush, Heightfield, SculptOp, sculpt};
//!
//! # fn main() -> engine_terrain::Result<()> {
//! // A flat 33 x 33 grid with 1 m spacing, raised by 2 m at its centre.
//! let mut field = Heightfield::new(33, 33, 1.0)?;
//! let brush = Brush { strength: 2.0, ..Brush::new([16.0, 16.0], 4.0) };
//! let report = sculpt(&mut field, &brush, SculptOp::Raise)?;
//! assert!(report.region.is_some() && report.changed > 0);
//! assert!((field.height_at(16.0, 16.0) - 2.0).abs() < 1e-4);
//! assert_eq!(field.height_at(0.0, 0.0), 0.0);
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
pub mod asset;
pub mod brush;
pub mod collision;
mod error;
pub mod heightfield;
pub mod lod;
pub mod mesh;
pub mod navigation;
pub mod noise;

pub use brush::{Brush, EditReport, SculptOp, paint_holes, paint_layer, sculpt};
pub use error::{Error, Result};
pub use heightfield::{
    Heightfield, HeightfieldParts, MAX_ABS_HEIGHT, MAX_LAYERS, MAX_SAMPLES, MAX_SIDE, MAX_SPACING,
    SampleRect, TerrainLayer, WEIGHT_SUM, triangulated,
};
pub use lod::{LodLayout, LodSettings, LodViewer, NodeKey, SelectedNode, Selection};
pub use mesh::{ChunkMesh, build_chunk_mesh};
pub use navigation::{NavInputOptions, NavSoup, navigation_soup};
