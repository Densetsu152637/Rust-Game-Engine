//! What a surface does with light: `engine-render-pipeline/src/wgsl/lit.wgsl`, without specular.
use super::input_error;
use super::path::product;
use super::scene::Hit;
use crate::atlas::geometry::{blend, corners, pick};
use crate::error::{LightmapError, Result};
use crate::types::{BakeInput, BakeMaterial, BakeTexture};

/// Most bytes in all textures together.
const MAX_TEXTURE_BYTES: u64 = 1 << 30;

/// The light that a surface adds to a path.
pub(super) enum Surface {
    /// Emits this radiance on both faces and reflects nothing.
    Emitter([f32; 3]),
    /// Reflects this share of the irradiance on either face evenly in all directions.
    Diffuse([f32; 3]),
}

pub(super) struct Materials<'a> {
    input: &'a BakeInput,
    /// The linear value of every sRGB byte.
    linear: [f32; 256],
}

impl<'a> Materials<'a> {
    /// Checks the textures and the material of every instance.
    pub(super) fn new(input: &'a BakeInput) -> Result<Self> {
        let bytes = input.textures.iter().map(|t| t.pixels.len() as u64);
        let bytes = bytes.fold(0, u64::saturating_add);
        if bytes > MAX_TEXTURE_BYTES {
            return Err(LightmapError::Limit {
                what: "texture bytes",
                value: bytes,
                max: MAX_TEXTURE_BYTES,
            });
        }
        for instance in &input.instances {
            check(&instance.material, &input.textures)
                .map_err(|message| input_error(&instance.entity, message))?;
        }
        Ok(Self {
            input,
            linear: std::array::from_fn(|byte| srgb_to_linear(byte as f64 / 255.0) as f32),
        })
    }

    /// The surface at `hit`.
    ///
    /// The base colour is `texture * vertex colour * tint` (`lit.wgsl:24`). An unlit surface shows
    /// it as it is (`lit.wgsl:59`). Any other one reflects `base colour * (1 - metallic)`
    /// diffusely (`brdf.wgsl:55`), with the metallic factor times the blue channel of its texture
    /// (`lit.wgsl:51`). The share is held within 0..=1, so that no surface returns more light
    /// than it receives.
    pub(super) fn surface(&self, hit: &Hit) -> Surface {
        const BLACK: Surface = Surface::Diffuse([0.0; 3]);
        let Some(instance) = self.input.instances.get(hit.instance) else {
            return BLACK;
        };
        let Some(mesh) = self.input.meshes.get(instance.mesh) else {
            return BLACK;
        };
        let Some(vertices) = corners(mesh, hit.triangle) else {
            return BLACK;
        };
        let material = &instance.material;
        let uv = pick(&mesh.uv, vertices).map_or([0.0; 2], |[a, b, c]| {
            [0, 1].map(|axis| {
                a[axis] * hit.weights[0] + b[axis] * hit.weights[1] + c[axis] * hit.weights[2]
            })
        });
        let color = pick(&mesh.colors, vertices).map_or([1.0; 3], |c| blend(c, hit.weights));
        let texel = self
            .texel(material.base_color, uv)
            .map_or([1.0; 3], |texel| {
                [0, 1, 2].map(|channel| self.linear[usize::from(texel[channel])])
            });
        // A negative colour is no light and no reflection.
        let base = [0, 1, 2].map(|channel| {
            let factor = product((color[channel] as f32).max(0.0), texel[channel]);
            product(factor, material.tint[channel].max(0.0))
        });
        if material.unlit {
            return Surface::Emitter(base);
        }
        let map = self
            .texel(material.metallic_roughness, uv)
            .map_or(1.0, |texel| f32::from(texel[2]) / 255.0);
        let diffuse = 1.0 - (material.metallic * map).clamp(0.0, 1.0);
        Surface::Diffuse(base.map(|value| (value * diffuse).min(1.0)))
    }

    /// The bytes of the texel at `uv`: nearest and clamped to the edge, like the sampler of the
    /// renderer (`engine nearest clamp sampler` in `builtin/mesh/pipelines.rs`). v = 0 is the
    /// top row.
    fn texel(&self, texture: Option<usize>, uv: [f64; 2]) -> Option<[u8; 4]> {
        let texture = self.input.textures.get(texture?)?;
        // The cast turns negative numbers into 0.
        let [column, row] = [0, 1].map(|axis| {
            let edge = texture.size[axis] as usize;
            ((uv[axis] * edge as f64) as usize).min(edge.saturating_sub(1))
        });
        let (texels, _) = texture.pixels.as_chunks::<4>();
        texels.get(row * texture.size[0] as usize + column).copied()
    }
}

/// Says what is wrong with a material.
fn check(material: &BakeMaterial, textures: &[BakeTexture]) -> std::result::Result<(), String> {
    if !material.tint.iter().all(|value| value.is_finite()) {
        return Err("the tint is not finite".to_owned());
    }
    if !material.metallic.is_finite() {
        return Err("the metallic factor is not finite".to_owned());
    }
    for index in [material.base_color, material.metallic_roughness]
        .into_iter()
        .flatten()
    {
        let Some(texture) = textures.get(index) else {
            return Err(format!("there is no texture {index}"));
        };
        let [width, height] = texture.size.map(u64::from);
        // The product of two `u32` values fits, but not always four times over.
        let whole = (width * height).checked_mul(4) == Some(texture.pixels.len() as u64);
        if !whole || texture.pixels.is_empty() {
            return Err(format!(
                "texture {index} holds {} bytes for {width}x{height} RGBA8 texels",
                texture.pixels.len()
            ));
        }
    }
    Ok(())
}

/// The sRGB decoding function for a value in 0..=1.
///
/// `powf` can differ between platforms. `x^2.4` is the fifth root of `x^12`, which Newton's
/// iteration finds with arithmetic that IEEE 754 fixes to the bit.
fn srgb_to_linear(encoded: f64) -> f64 {
    if encoded <= 0.040_45 {
        return encoded / 12.92;
    }
    let base = (encoded + 0.055) / 1.055;
    let cube = base * base * base;
    let power = cube * cube * cube * cube;
    // Far above the root, a step takes off a fifth. The smallest root is 0.0031, so it is close
    // after 26 steps, and each later one doubles the correct digits.
    let mut root = 1.0_f64;
    for _ in 0..40 {
        let fourth = root * root * root * root;
        root -= (root * fourth - power) / (5.0 * fourth);
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_bytes_decode_like_the_standard() {
        for byte in 0..=255_u8 {
            let encoded = f64::from(byte) / 255.0;
            let expected = if encoded <= 0.040_45 {
                encoded / 12.92
            } else {
                ((encoded + 0.055) / 1.055).powf(2.4)
            };
            let decoded = srgb_to_linear(encoded);
            assert!((decoded - expected).abs() <= 1.0e-13, "{byte}: {decoded}");
        }
    }
}
