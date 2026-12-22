//! The path-traced bake. Filled by roadmap node `lightmap-trace`.
use crate::error::{LightmapError, Result};
use crate::output::{AtlasPlan, BakeControl, BakeOutput};
use crate::settings::BakeSettings;
use crate::types::BakeInput;

/// Bakes `plan`. The same input, settings and plan give the same bytes for any thread count.
///
/// Not supported yet: until roadmap node `lightmap-trace` lands, every call fails.
///
/// # Errors
/// Returns [`LightmapError::Unsupported`].
pub fn bake(
    input: &BakeInput,
    settings: &BakeSettings,
    plan: &AtlasPlan,
    control: &BakeControl<'_>,
) -> Result<BakeOutput> {
    let _ = (input, settings, plan, control);
    Err(LightmapError::Unsupported("bake"))
}
