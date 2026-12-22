//! Whether the lightmaps of a scene are up to date. Filled by roadmap node `lightmap-publish`.
use super::error::LightmapToolError;
use super::types::{BakeState, CollectedScene, Result};
use std::path::Path;

/// The state as far as the files alone decide it: [`BakeState::Missing`],
/// [`BakeState::Incomplete`] or [`BakeState::Supplied`]. `None` means [`BakeState::Fresh`] or
/// [`BakeState::Stale`], which needs [`state()`]. The startup scene is checked when `scene` is
/// absent.
///
/// Not supported yet: until roadmap node `lightmap-publish` lands, every call fails.
///
/// # Errors
/// Returns [`LightmapToolError::Unsupported`].
pub fn preflight(manifest: &Path, scene: Option<&Path>) -> Result<Option<BakeState>> {
    let _ = (manifest, scene);
    Err(LightmapToolError::Unsupported("preflight"))
}

/// Repeats the checks of [`preflight`], then compares the input hash.
///
/// Not supported yet: until roadmap node `lightmap-publish` lands, every call fails.
///
/// # Errors
/// Returns [`LightmapToolError::Unsupported`].
pub fn state(collected: &CollectedScene) -> Result<BakeState> {
    let _ = collected;
    Err(LightmapToolError::Unsupported("state"))
}
