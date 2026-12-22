//! The seam fit. Filled by roadmap node `lightmap-seams`.
use crate::denoise::TracedRegion;
use crate::error::{LightmapError, Result};
use crate::output::LightmapImage;
use crate::types::BakeInput;

/// Makes both sides of a 3D edge agree where its second UV set is split.
///
/// Not supported yet: until roadmap node `lightmap-seams` lands, every call fails.
///
/// # Errors
/// Returns [`LightmapError::Unsupported`].
#[doc(hidden)]
pub fn fit_seams(
    input: &BakeInput,
    regions: &[TracedRegion],
    maps: &mut [LightmapImage],
) -> Result<()> {
    let _ = (input, regions, maps);
    Err(LightmapError::Unsupported("seams"))
}
