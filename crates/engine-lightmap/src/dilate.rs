//! Fills texels without light from their neighbours. Filled by roadmap node `lightmap-atlas`.
use crate::output::{LightmapImage, Region};

/// Fills texels whose `valid` is false, and `padding` texels around the region.
/// A region without a valid texel is left unchanged.
///
/// Until roadmap node `lightmap-atlas` lands, this does nothing. No bake sees that, because
/// [`bake()`](crate::bake()) fails first.
#[doc(hidden)]
pub fn dilate(map: &mut LightmapImage, region: &Region, valid: &[bool], padding: u32) {
    let _ = (map, region, valid, padding);
}
