//! Checks second UV sets and packs the regions. Filled by roadmap node `lightmap-atlas`.
use crate::error::{LightmapError, Result};
use crate::output::AtlasPlan;
use crate::settings::BakeSettings;
use crate::types::BakeInput;

/// Validates the second UV sets, sizes a region for every receiver and packs them.
/// `texel_budget` bounds the sum of all map texels.
///
/// Not supported yet: until roadmap node `lightmap-atlas` lands, every call fails.
///
/// # Errors
/// Returns [`LightmapError::Unsupported`].
pub fn plan(input: &BakeInput, settings: &BakeSettings, texel_budget: u64) -> Result<AtlasPlan> {
    let _ = (input, settings, texel_budget);
    Err(LightmapError::Unsupported("atlas"))
}
