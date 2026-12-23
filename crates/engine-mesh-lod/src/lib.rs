//! Pure-Rust CPU mesh LOD toolkit.
//!
//! * [`simplify`](fn@simplify): quadric edge-collapse simplification with attribute costs.
//! * [`build_lod_chain`], [`select_lod`], [`ScreenSizeLods`]: LOD chains and selection.
//! * [`build_hlod`]: spatial clustering and proxy meshes for static instances.
//! * [`Frustum`], [`cull_spheres`], [`cull_aabbs`]: culling math (WebGPU depth 0..1).
//!
//! No GPU code; the only dependencies are `glam` (math) and `thiserror` (for
//! [`MeshLodError`], the error of every fallible entry point). See
//! `docs/rendering-lod.md` for algorithms, guarantees and limits.
//!
//! ```
//! use engine_mesh_lod::{LodTarget, MeshData, SimplifyOptions, build_lod_chain, simplify};
//! use glam::Vec3;
//!
//! // A flat 4 x 4 cell grid: 32 triangles.
//! let n = 4u32;
//! let positions = (0..=n)
//!     .flat_map(|j| (0..=n).map(move |i| Vec3::new(i as f32, 0.0, j as f32)))
//!     .collect();
//! let mut indices = Vec::new();
//! for j in 0..n {
//!     for i in 0..n {
//!         let a = j * (n + 1) + i;
//!         indices.extend([a, a + n + 1, a + 1, a + 1, a + n + 1, a + n + 2]);
//!     }
//! }
//! let mesh = MeshData::new(positions, indices);
//!
//! let result = simplify(&mesh, &SimplifyOptions::to_triangle_count(8))?;
//! assert!(result.final_triangles <= 8);
//! assert!(result.reached_target);
//!
//! let chain = build_lod_chain(&mesh, &[LodTarget::Ratio(0.5)], &SimplifyOptions::default())?;
//! assert_eq!(chain.levels.len(), 2);
//! assert_eq!(chain.levels[0].triangle_count, 32);
//!
//! // Empty input is rejected, never simplified.
//! let empty = MeshData::default();
//! assert!(simplify(&empty, &SimplifyOptions::to_triangle_count(1)).is_err());
//! # Ok::<(), engine_mesh_lod::MeshLodError>(())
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

pub mod bounds;
pub mod cull;
pub mod distance;
pub mod error;
pub mod hlod;
pub mod lod;
pub mod mesh;
pub mod simplify;

pub use bounds::{Aabb, BoundingSphere};
pub use cull::{Containment, Frustum, cull_aabbs, cull_spheres};
pub use distance::{distance_to_surface, mesh_error};
pub use error::{MeshLodError, Result};
pub use hlod::{HlodCluster, HlodInstance, HlodOptions, build_hlod};
pub use lod::{
    LodChain, LodLevel, LodSelectionParams, LodTarget, ScreenSizeLods, build_lod_chain,
    level_pixel_error, projected_error_pixels, screen_height_fraction, select_lod,
};
pub use mesh::MeshData;
pub use simplify::{SimplifyOptions, SimplifyResult, simplify};
