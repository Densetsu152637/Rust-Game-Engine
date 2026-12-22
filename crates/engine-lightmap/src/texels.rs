//! The covered texels of a region. Filled by roadmap node `lightmap-atlas`.
use crate::output::Region;
use crate::types::BakeInput;

/// One covered texel of a region, in world space, before the choice of side.
#[derive(Clone, Copy, Debug, PartialEq)]
#[doc(hidden)]
pub struct Texel {
    /// Column and row within the region.
    pub at: [u32; 2],
    /// The triangle that covers the texel.
    pub triangle: u32,
    /// The surface point that the texel stands for.
    pub position: glam::Vec3,
    /// Unit normal, interpolated or of the face.
    pub normal: glam::Vec3,
    /// Unit normal of the face, on the same side as `normal`.
    pub face_normal: glam::Vec3,
}

/// The covered texels of `region`.
///
/// Until roadmap node `lightmap-atlas` lands, the list is always empty. No bake sees that,
/// because [`bake()`](crate::bake()) fails first.
#[doc(hidden)]
#[must_use]
pub fn texels(input: &BakeInput, region: &Region) -> Vec<Texel> {
    let _ = (input, region);
    Vec::new()
}
