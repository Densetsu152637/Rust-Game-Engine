//! Deterministic bounding volume hierarchy, vector math and random streams shared by the
//! CPU ray tracers of the engine (`engine-acoustics` and `engine-lightmap`).
//!
//! [`build`] makes a deterministic binned-SAH tree of flat [`BvhNode`] values over one
//! [`math::Aabb`] per primitive, and [`refit`] updates its boxes. [`math`] has the vector,
//! affine, box and ray-test helpers, and [`rng`] the random streams, whose integer outputs
//! match the GPU tracer bit for bit, and sampling that agrees with it to rounding.
//! `engine-acoustics` re-exports these at its old paths. The interface is in
//! `docs/decisions/lightmap-baker.md`, section "Interfaces between nodes".
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod bvh;
pub mod math;
pub mod rng;

pub use bvh::{BuildError, BvhNode, MAX_BVH_DEPTH, MESH_MAX_LEAF, SAH_BINS, build, refit};
