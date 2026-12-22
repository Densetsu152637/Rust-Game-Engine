//! The denoiser. Filled by roadmap node `lightmap-denoise`.
use crate::error::{LightmapError, Result};
use crate::output::Region;
use crate::texels::Texel;

/// The traced light of one region, before the filters.
#[doc(hidden)]
pub struct TracedRegion {
    /// Where the region lies.
    pub region: Region,
    /// Its covered texels.
    pub texels: Vec<Texel>,
    /// One value per texel, each from half the samples.
    pub halves: [Vec<[f32; 3]>; 2],
    /// One flag per texel; false for a texel inside a solid mesh.
    pub valid: Vec<bool>,
}

/// Removes noise from both halves of `region`.
///
/// Not supported yet: until roadmap node `lightmap-denoise` lands, every call fails.
///
/// # Errors
/// Returns [`LightmapError::Unsupported`].
#[doc(hidden)]
pub fn denoise(region: &mut TracedRegion) -> Result<()> {
    let _ = region;
    Err(LightmapError::Unsupported("denoise"))
}
