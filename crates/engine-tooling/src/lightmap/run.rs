//! The whole bake of a scene. Filled by roadmap node `lightmap-cli-mcp`.
use super::error::LightmapToolError;
use super::types::{Result, RunReport, RunRequest};
use std::path::Path;

/// Bakes the scene of `request` when its state asks for it, and publishes the result.
///
/// Not supported yet: until roadmap node `lightmap-cli-mcp` lands, every call fails and changes
/// no file.
///
/// # Errors
/// Returns [`LightmapToolError::Unsupported`].
pub fn run(
    manifest: &Path,
    request: &RunRequest,
    control: &engine_lightmap::BakeControl<'_>,
) -> Result<RunReport> {
    let _ = (manifest, request, control);
    Err(LightmapToolError::Unsupported("run"))
}
