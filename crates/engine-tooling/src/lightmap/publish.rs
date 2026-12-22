//! The project lock and the transactional publish. Filled by roadmap node `lightmap-publish`.
use super::error::LightmapToolError;
use super::types::{CollectedScene, PublishOptions, PublishReport, Result};
use std::path::Path;

/// Exclusive project lock, held from before `collect` until after `publish`. Dropping it frees
/// the project.
#[allow(dead_code, reason = "`lock` creates it once `lightmap-publish` lands")]
pub struct BakeLock {
    file: std::fs::File,
}

/// Takes the lock of the project at `root`.
///
/// Not supported yet: until roadmap node `lightmap-publish` lands, every call fails.
///
/// # Errors
/// Returns [`LightmapToolError::Unsupported`].
pub fn lock(root: &Path) -> Result<BakeLock> {
    let _ = root;
    Err(LightmapToolError::Unsupported("lock"))
}

/// Writes `output` into the project: maps, descriptor, manifest, scene and record.
///
/// Not supported yet: until roadmap node `lightmap-publish` lands, every call fails and changes
/// no file.
///
/// # Errors
/// Returns [`LightmapToolError::Unsupported`].
pub fn publish(
    lock: &BakeLock,
    collected: &CollectedScene,
    output: &engine_lightmap::BakeOutput,
    options: PublishOptions,
) -> Result<PublishReport> {
    let _ = (lock, collected, output, options);
    Err(LightmapToolError::Unsupported("publish"))
}
