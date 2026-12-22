//! Bounded glTF ingestion and typed runtime asset ownership.
//! Project manifests remain the authority for stable authored asset IDs.
//!
//! [`import_gltf`] reads an untrusted glTF or GLB file within [`ImportLimits`];
//! [`AssetStore`] owns runtime values behind generational [`AssetHandle`]s.
//!
//! ```
//! use engine_assets::{AssetStore, CacheFingerprint, LoadedAsset};
//!
//! # fn main() -> engine_assets::Result<()> {
//! let mut store = AssetStore::default();
//! let handle = store.load(LoadedAsset {
//!     value: 7_u32,
//!     fingerprint: CacheFingerprint([0; 32]),
//! });
//! assert_eq!(store.get(handle), Some(&7));
//! assert_eq!(store.unload(handle)?, 7);
//! assert_eq!(store.get(handle), None);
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
mod import;
mod model;
mod store;

pub use import::{IMPORTER_VERSION, ImportLimits, import_gltf};
pub use model::*;
pub use store::{AssetHandle, AssetStore, LoadedAsset};

/// Errors from the asset trust boundary and runtime store.
#[derive(Debug)]
#[non_exhaustive]
pub enum AssetError {
    /// Reading or resolving a file failed.
    Io(std::io::Error),
    /// The data is malformed; the message names the failed check.
    Invalid(String),
    /// An import limit was exceeded; the text names which one.
    Limit(&'static str),
    /// A source or dependency path resolves outside the project root.
    OutsideProject,
    /// The data uses a feature the importer does not accept.
    Unsupported(String),
    /// The handle is stale or was not issued by this store.
    InvalidHandle,
}
impl std::fmt::Display for AssetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "asset I/O: {e}"),
            Self::Invalid(e) => write!(f, "invalid asset: {e}"),
            Self::Limit(e) => write!(f, "asset limit exceeded: {e}"),
            Self::OutsideProject => f.write_str("asset path is outside the project root"),
            Self::Unsupported(e) => write!(f, "unsupported asset feature: {e}"),
            Self::InvalidHandle => f.write_str("stale or unknown asset handle"),
        }
    }
}
impl std::error::Error for AssetError {}
impl From<std::io::Error> for AssetError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
/// The result of this crate's fallible functions.
pub type Result<T> = std::result::Result<T, AssetError>;
