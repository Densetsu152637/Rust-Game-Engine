//! Removes a bake. Filled by roadmap node `lightmap-publish`.
use super::error::LightmapToolError;
use super::publish::BakeLock;
use super::types::{PublishOptions, Result, ToolWarning};
use std::path::Path;

/// Restores what the scene had before its first bake and deletes the maps. The startup scene is
/// cleared when `scene` is absent.
///
/// Not supported yet: until roadmap node `lightmap-publish` lands, every call fails and changes
/// no file.
///
/// # Errors
/// Returns [`LightmapToolError::Unsupported`].
pub fn clear(
    lock: &BakeLock,
    manifest: &Path,
    scene: Option<&Path>,
    options: PublishOptions,
) -> Result<Vec<ToolWarning>> {
    let _ = (lock, manifest, scene, options);
    Err(LightmapToolError::Unsupported("clear"))
}
