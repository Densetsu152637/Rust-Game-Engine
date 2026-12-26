//! Read-only inputs offered between the ray query and conventional denoising.

use crate::RtEffect;
use wgpu::{Texture, TextureFormat};

/// Record work reading the current signal. Do not submit the encoder, write
/// the textures or reuse their contents after this evaluation.
pub type ReconstructionObserver =
    Box<dyn FnMut(&mut wgpu::CommandEncoder, ReconstructionInputs<'_>) + Send>;

/// One successfully traced signal and its visible material guides.
/// Signals for the same camera evaluation share the view and frame IDs.
pub struct ReconstructionInputs<'a> {
    /// Camera view identifier.
    pub view: u64,
    /// Renderer evaluation serial.
    pub frame: u64,
    /// Internal render size, in pixels.
    pub size: [u32; 2],
    /// Which raw lighting signal this is.
    pub effect: RtEffect,
    /// Unfiltered kernel output. R32F for visibility and AO, RGBA16F for
    /// GI and reflections (alpha carries reflection distance or flags).
    pub noisy: &'a Texture,
    /// Linear diffuse albedo and lit coverage (RGBA16F).
    pub diffuse: &'a Texture,
    /// Specular F0 and lit coverage (RGBA16F).
    pub specular: &'a Texture,
    /// Normal-mapped world normal and perceptual roughness (RGBA16F).
    pub normal_roughness: &'a Texture,
}

impl ReconstructionInputs<'_> {
    /// Whether the guides and raw signal match this effect and render size.
    pub fn is_compatible(&self) -> bool {
        let textures = [
            self.noisy,
            self.diffuse,
            self.specular,
            self.normal_roughness,
        ];
        matches_layout(
            self.effect,
            self.size,
            textures.map(|t| ([t.width(), t.height()], t.format())),
        )
    }
}

fn matches_layout(
    effect: RtEffect,
    size: [u32; 2],
    textures: [([u32; 2], TextureFormat); 4],
) -> bool {
    let color = TextureFormat::Rgba16Float;
    let signal = match effect {
        RtEffect::Shadows | RtEffect::AmbientOcclusion => TextureFormat::R32Float,
        RtEffect::Reflections | RtEffect::DiffuseGi => color,
    };
    let guide = (size, color);
    !size.contains(&0) && textures == [(size, signal), guide, guide, guide]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_signals_and_guides_must_match_the_current_render_size_and_format() {
        let old = [128, 96];
        let size = [64, 48];
        let mut textures = [(size, TextureFormat::Rgba16Float); 4];
        for effect in [RtEffect::DiffuseGi, RtEffect::Reflections] {
            assert!(matches_layout(effect, size, textures));
            assert!(!matches_layout(effect, old, textures));
            for slot in 0..4 {
                let mut stale = textures;
                stale[slot].0 = old;
                assert!(!matches_layout(effect, size, stale));
                let mut wrong = textures;
                wrong[slot].1 = TextureFormat::R32Float;
                assert!(!matches_layout(effect, size, wrong));
            }
        }
        textures[0].1 = TextureFormat::R32Float;
        for effect in [RtEffect::Shadows, RtEffect::AmbientOcclusion] {
            assert!(matches_layout(effect, size, textures));
        }
        let empty = [([0, 0], TextureFormat::Rgba16Float); 4];
        assert!(!matches_layout(RtEffect::DiffuseGi, [0, 0], empty));
    }
}
