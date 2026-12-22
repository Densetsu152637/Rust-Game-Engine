//! Reads a scene into a bake input and its hash. Filled by roadmap node `lightmap-collect`.
use super::error::LightmapToolError;
use super::types::{CollectRequest, CollectedScene, Result};
use std::path::Path;

/// Reads the scene of `request` from the project at `manifest`. It hashes the source files before
/// it reads them, and works when baked payloads are missing.
///
/// Not supported yet: until roadmap node `lightmap-collect` lands, every call fails.
///
/// # Errors
/// Returns [`LightmapToolError::Unsupported`].
pub fn collect(manifest: &Path, request: &CollectRequest) -> Result<CollectedScene> {
    let _ = (manifest, request);
    Err(LightmapToolError::Unsupported("collect"))
}
