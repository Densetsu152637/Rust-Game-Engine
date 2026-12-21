//! The crate's error type.

use crate::{MAX_EDGE, MAX_PYRAMID_BYTES, MAX_QUERIES};

/// Why a Hi-Z kernel, view, encode or CPU reference call failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HiZError {
    /// The adapter or device lacks a feature or limit the kernels need.
    #[error("Hi-Z unsupported: {0}")]
    Unsupported(&'static str),
    /// A view edge is zero or larger than [`MAX_EDGE`].
    #[error("view size {0:?} must be 1..={MAX_EDGE} on each axis")]
    InvalidSize([u32; 2]),
    /// The mips of one view would exceed [`MAX_PYRAMID_BYTES`].
    #[error("pyramid exceeds {MAX_PYRAMID_BYTES} bytes")]
    PyramidTooLarge,
    /// A view was asked to hold more than [`MAX_QUERIES`] queries.
    #[error("query capacity {0} exceeds {MAX_QUERIES}")]
    CapacityTooLarge(u32),
    /// A view or its query buffers exceed a limit of this device.
    #[error("{0}")]
    DeviceLimit(&'static str),
    /// The source depth texture or viewport breaks the encode contract.
    #[error("invalid Hi-Z source: {0}")]
    InvalidSource(&'static str),
    /// An encode passed more queries than the view was created for.
    #[error("query count {count} exceeds view capacity {capacity}")]
    TooManyQueries {
        /// Queries passed to the encode.
        count: usize,
        /// Capacity of the view.
        capacity: u32,
    },
    /// CPU reference input whose shape does not match its size.
    #[error("invalid reference input: {0}")]
    InvalidReference(&'static str),
}

/// Result alias for this crate, defaulting to [`HiZError`].
pub type Result<T, E = HiZError> = std::result::Result<T, E>;
