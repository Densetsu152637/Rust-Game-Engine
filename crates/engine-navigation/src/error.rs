//! The crate's error type, its result alias and the crate-private `ensure!` helper.
//!
//! Every fallible function returns [`Result`], whose [`Error`] is a `thiserror` enum.
//! `Display` prints the same short message the crate has always produced (such as
//! `"invalid crowd agent"`), except that empty input to `Graph::new` and `bake` now has
//! its own message (`"graph is empty"`, `"navigation geometry is empty"`).

/// The result of this crate's fallible functions.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error from grid, graph, NavMesh, overlay or crowd navigation.
///
/// Each variant carries a fixed message naming the failed check; none has a source.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// An input failed a precondition: a value out of range or non-finite, a malformed
    /// triangle, an overlay used with another mesh, or a broken internal corridor.
    #[error("{0}")]
    Invalid(&'static str),
    /// A fixed capacity, limit or work budget was exceeded (agents, obstacles, links,
    /// formations, polygons, raster cells, bake work, identifiers).
    #[error("{0}")]
    LimitExceeded(&'static str),
    /// A handle does not name a live item: an unknown crowd agent, formation, off-mesh
    /// link, a missing formation leader or a route link removed mid-query.
    #[error("{0}")]
    NotFound(&'static str),
}

/// Returns early with `$error` unless `$condition` holds.
macro_rules! ensure {
    ($condition:expr, $error:expr $(,)?) => {
        // A `match` instead of `if !cond`: negating a float comparison trips
        // `clippy::neg_cmp_op_on_partial_ord`, and NaN must keep failing the check.
        match $condition {
            true => {}
            false => return Err($error),
        }
    };
}
pub(crate) use ensure;
