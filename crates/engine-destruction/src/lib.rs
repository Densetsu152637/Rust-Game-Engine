//! Deterministic Voronoi pre-fracture of closed triangle meshes and convex polygons.
//!
//! The crate depends on `glam`, `thiserror` and `std` only. Given a closed mesh and a seed pattern it
//! computes one Voronoi cell per seed by half-space clipping the mesh, closes every cut with
//! cap faces, and reports per fragment a convex hull (collider), an exact triangle mesh whose
//! cap triangles are flagged interior, volume, centroid and inertia. See
//! `docs/physics-destruction.md` for the algorithm, robustness notes and limits.
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod convex;
mod decompose;
mod fracture;
mod fracture2d;
mod hull;
mod mass;
mod mesh;
mod rng;
mod seeds;
mod solid;
mod triangulate;

pub use fracture::{
    Fracture, Fragment, FragmentMesh, fracture, fracture_with_seeds, generate_seeds,
};
pub use fracture2d::{Fracture2, Fragment2, Pattern2, fracture_polygon};
pub use mesh::{Mesh, Topology, topology};
pub(crate) use seeds::IMPACT_CLUSTER_FRACTION;

use glam::Vec3;

/// Hard caps that keep a fracture bounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Most seeds (and so most fragments per seed cell) accepted. Default 256.
    pub max_fragments: usize,
    /// Most vertices in the input mesh and in the combined fragment meshes. Default 65536.
    pub max_vertices: usize,
    /// Most triangles in the input mesh. Default 20000.
    pub max_input_triangles: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_fragments: 256,
            max_vertices: 65_536,
            max_input_triangles: 20_000,
        }
    }
}
/// How seed points are distributed.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Pattern {
    /// `count` seeds uniformly inside the solid.
    Uniform {
        /// Number of seeds, `1..=Limits::max_fragments`.
        count: usize,
        /// Seed of the random stream.
        seed: u64,
    },
    /// 75% of the seeds fall within `radius` of `point` (density rising toward it), the rest
    /// are uniform, so fragments are small near the impact and large far from it.
    Impact {
        /// Number of seeds, `1..=Limits::max_fragments`.
        count: usize,
        /// Seed of the random stream.
        seed: u64,
        /// Impact point in mesh coordinates (finite).
        point: Vec3,
        /// Radius of the dense cluster around `point` (finite, positive).
        radius: f32,
    },
}
impl Pattern {
    /// Number of seeds the pattern asks for.
    pub fn count(&self) -> usize {
        match *self {
            Self::Uniform { count, .. } | Self::Impact { count, .. } => count,
        }
    }
    /// Seed of the pattern's random stream.
    pub fn seed(&self) -> u64 {
        match *self {
            Self::Uniform { seed, .. } | Self::Impact { seed, .. } => seed,
        }
    }
    /// Check the pattern against `limits`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPattern`] when the count is outside `1..=limits.max_fragments`, or an
    /// impact point is non-finite or its radius is not finite and positive.
    pub fn validate(&self, limits: &Limits) -> Result<()> {
        if !(1..=limits.max_fragments).contains(&self.count()) {
            return Err(Error::InvalidPattern("fragment count out of range"));
        }
        if let Self::Impact { point, radius, .. } = *self
            && (!point.is_finite() || !radius.is_finite() || radius <= 0.)
        {
            return Err(Error::InvalidPattern(
                "impact point must be finite and radius positive",
            ));
        }
        Ok(())
    }
}
/// Why a fracture request was refused. Every message names the offending input.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The input mesh or polygon is empty or too small, over an input cap of [`Limits`]
    /// (triangles, vertices), non-finite, open, non-manifold, encloses nothing, or (2D) is
    /// not convex.
    #[error("invalid mesh: {0}")]
    InvalidMesh(&'static str),
    /// The seed pattern or explicit seed list is empty, over [`Limits::max_fragments`], or
    /// non-finite.
    #[error("invalid pattern: {0}")]
    InvalidPattern(&'static str),
    /// The fracture output grew past [`Limits::max_fragments`] fragments or
    /// [`Limits::max_vertices`] fragment vertices.
    #[error("limit exceeded: {0}")]
    LimitExceeded(&'static str),
    /// The input points do not span a volume.
    #[error("degenerate input: {0}")]
    Degenerate(&'static str),
    /// The clipping hit a configuration it cannot resolve robustly (reported, never papered
    /// over with wrong geometry).
    #[error("non-robust geometry: {0}")]
    NonRobust(&'static str),
}
/// Result type of the fracture API.
pub type Result<T> = std::result::Result<T, Error>;
