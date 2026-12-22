use crate::error::{Error, Result, ensure};
use glam::Vec3;

/// Largest finite half float.
pub const MAX_HALF: f32 = 65_504.0;
/// Longest edge of a radiance image in texels.
pub const MAX_RADIANCE_EDGE: u32 = 2048;
/// Largest environment cube face edge.
pub const MAX_CUBE_SIZE: u32 = 256;
/// Most local probes per scene.
pub const MAX_PROBES: usize = 16;
/// Most environments per set: every probe and the global one.
pub const MAX_ENVIRONMENTS: usize = MAX_PROBES + 1;
/// Most lightmaps per set.
pub const MAX_LIGHTMAPS: usize = 8;
/// Separate ceilings for decoded data (RGB32, or RGB9E5 lightmaps) and resident textures
/// (RGBA16, or RGB9E5 lightmaps).
pub const MAX_RADIANCE_BYTES: u64 = 128 * 1024 * 1024;

/// Linear, unexposed RGB radiance, top row first. Alpha is not represented.
/// Values must survive conversion to finite half floats; there is no clamping.
/// A lightmap can hold RGB9E5 words instead, which are uploaded as they are.
#[derive(Clone, Debug, PartialEq)]
pub struct RadianceImage {
    size: [u32; 2],
    texels: Texels,
}

#[derive(Clone, Debug, PartialEq)]
enum Texels {
    Rgb32(Vec<[f32; 3]>),
    Rgb9e5(Vec<u32>),
}

/// Checks the dimensions of an image with `texels` texels.
fn check_size(size: [u32; 2], texels: usize) -> Result<()> {
    ensure!(
        size.iter().all(|&n| n > 0 && n <= MAX_RADIANCE_EDGE),
        "indirect image dimensions must be 1..={MAX_RADIANCE_EDGE}"
    );
    ensure!(
        texels as u64 == u64::from(size[0]) * u64::from(size[1]),
        "indirect image texel count does not match its dimensions"
    );
    Ok(())
}

impl RadianceImage {
    /// A validated image of row-major `pixels`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for a zero or oversized
    /// dimension, a wrong texel count or a value outside `0..=MAX_HALF`.
    pub fn new(size: [u32; 2], pixels: Vec<[f32; 3]>) -> Result<Self> {
        check_size(size, pixels.len())?;
        ensure!(
            pixels
                .iter()
                .flatten()
                .all(|v| v.is_finite() && (0.0..=MAX_HALF).contains(v)),
            "indirect radiance must be finite, nonnegative and <= {MAX_HALF}"
        );
        Ok(Self {
            size,
            texels: Texels::Rgb32(pixels),
        })
    }

    /// A lightmap of row-major RGB9E5 `words`, in the layout of
    /// [`wgpu::TextureFormat::Rgb9e5Ufloat`]: red in the lowest 9 bits, then green and
    /// blue, and the shared exponent in the highest 5. Every word is a valid radiance.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for a zero or oversized
    /// dimension or a wrong texel count.
    pub fn from_rgb9e5(size: [u32; 2], words: Vec<u32>) -> Result<Self> {
        check_size(size, words.len())?;
        Ok(Self {
            size,
            texels: Texels::Rgb9e5(words),
        })
    }

    /// Width and height in texels.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }
    /// Row-major RGB texels; empty for an image of [`Self::rgb9e5`] words.
    pub fn pixels(&self) -> &[[f32; 3]] {
        match &self.texels {
            Texels::Rgb32(pixels) => pixels,
            Texels::Rgb9e5(_) => &[],
        }
    }
    /// Row-major RGB9E5 words, or `None` for an image of [`Self::pixels`].
    pub fn rgb9e5(&self) -> Option<&[u32]> {
        match &self.texels {
            Texels::Rgb32(_) => None,
            Texels::Rgb9e5(words) => Some(words),
        }
    }
    /// Bytes of the texels in memory: 12 for RGB32, 4 for RGB9E5.
    pub fn decoded_bytes(&self) -> u64 {
        match &self.texels {
            Texels::Rgb32(pixels) => pixels.len() as u64 * 12,
            Texels::Rgb9e5(words) => words.len() as u64 * 4,
        }
    }
    /// Bytes of the texture: 8 per texel for RGBA16, 4 for RGB9E5.
    pub fn texture_bytes(&self) -> u64 {
        match &self.texels {
            Texels::Rgb32(pixels) => pixels.len() as u64 * 8,
            Texels::Rgb9e5(words) => words.len() as u64 * 4,
        }
    }

    /// Explicit scale for callers that need exposed input data. GPU upload never
    /// applies an implicit camera exposure. Overflow is an error, not saturation.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if `scale` is negative or not
    /// finite, a scaled value leaves the valid range, or the image holds RGB9E5 words.
    pub fn scaled(&self, scale: f32) -> Result<Self> {
        ensure!(
            scale.is_finite() && scale >= 0.0,
            "radiance scale must be finite and nonnegative"
        );
        let Texels::Rgb32(pixels) = &self.texels else {
            return Err(Error::Invalid("an RGB9E5 image cannot be scaled".into()));
        };
        Self::new(
            self.size,
            pixels.iter().map(|p| p.map(|v| v * scale)).collect(),
        )
    }
}

/// Preconvolved incident diffuse radiance (irradiance / pi) in the exact basis
/// [1, x, y, z, xy, yz, 3z*z-1, xz, x*x-y*y]. Normalization is in the coefficients.
/// Negative coefficients are valid. Coordinates are the environment's local axes.
#[derive(Clone, Debug, PartialEq)]
pub struct DiffusePolynomial([[f32; 3]; 9]);

impl DiffusePolynomial {
    /// Validated coefficients.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for a non-finite value or one
    /// beyond half-float magnitude.
    pub fn new(coefficients: [[f32; 3]; 9]) -> Result<Self> {
        ensure!(
            coefficients
                .iter()
                .flatten()
                .all(|v| v.is_finite() && v.abs() <= MAX_HALF),
            "diffuse polynomial coefficients must be finite and within half-float magnitude"
        );
        Ok(Self(coefficients))
    }

    /// The nine RGB coefficients.
    pub fn coefficients(&self) -> &[[f32; 3]; 9] {
        &self.0
    }

    /// Unit direction required; clamping applies to the reconstructed signal,
    /// never to its signed coefficients. Calculation stays in f32.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if `direction` is not a finite
    /// unit vector.
    pub fn evaluate(&self, direction: Vec3) -> Result<Vec3> {
        ensure!(
            direction.is_finite() && (direction.length_squared() - 1.0).abs() <= 1e-3,
            "diffuse polynomial requires a finite unit direction"
        );
        let Vec3 { x, y, z } = direction;
        let basis = [
            1.0,
            x,
            y,
            z,
            x * y,
            y * z,
            3.0 * z * z - 1.0,
            x * z,
            x * x - y * y,
        ];
        let result = self
            .0
            .iter()
            .zip(basis)
            .fold(Vec3::ZERO, |sum, (c, b)| sum + Vec3::from_array(*c) * b);
        Ok(result.max(Vec3::ZERO))
    }
}

/// Complete, externally GGX-prefiltered cube mip chain. Face order is
/// +X,-X,+Y,-Y,+Z,-Z; all six faces at a level have the same dimensions.
/// No convolution or scene baking is performed by this type or its uploader.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvironmentData {
    diffuse: DiffusePolynomial,
    mips: Vec<[RadianceImage; 6]>,
}

impl EnvironmentData {
    /// A validated environment.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for an empty or incomplete mip
    /// chain, faces of the wrong size or in RGB9E5, or data over the byte budget.
    pub fn new(diffuse: DiffusePolynomial, mips: Vec<[RadianceImage; 6]>) -> Result<Self> {
        let first = mips
            .first()
            .ok_or_else(|| Error::Invalid("environment needs a cube mip chain".into()))?;
        let [edge, height] = first[0].size();
        ensure!(
            edge == height && edge.is_power_of_two() && edge <= MAX_CUBE_SIZE,
            "environment faces must be square power-of-two images <= {MAX_CUBE_SIZE}"
        );
        ensure!(
            mips.len() == edge.ilog2() as usize + 1,
            "environment needs every mip down to 1x1"
        );
        for (level, faces) in mips.iter().enumerate() {
            let expected = [edge >> level; 2];
            ensure!(
                faces.iter().all(|face| face.size() == expected),
                "environment mip {level} must contain six {expected:?} faces"
            );
            ensure!(
                faces.iter().all(|face| face.rgb9e5().is_none()),
                "environment faces cannot be RGB9E5"
            );
        }
        let data = Self { diffuse, mips };
        ensure!(
            data.decoded_bytes() <= MAX_RADIANCE_BYTES,
            "environment decoded budget exceeded"
        );
        Ok(data)
    }

    /// The diffuse radiance polynomial.
    pub fn diffuse(&self) -> &DiffusePolynomial {
        &self.diffuse
    }
    /// Cube faces of every mip, largest first.
    pub fn mips(&self) -> &[[RadianceImage; 6]] {
        &self.mips
    }
    /// Face edge of the largest mip.
    pub fn edge(&self) -> u32 {
        self.mips[0][0].size()[0]
    }
    /// Bytes of all decoded faces.
    pub fn decoded_bytes(&self) -> u64 {
        self.mips
            .iter()
            .flatten()
            .map(RadianceImage::decoded_bytes)
            .sum()
    }
    /// Bytes of the cube texture.
    pub fn texture_bytes(&self) -> u64 {
        self.mips
            .iter()
            .flatten()
            .map(RadianceImage::texture_bytes)
            .sum()
    }
}

/// Atomic planning budget for DISTINCT resources in a prepared set. Callers
/// sharing a resource count it once; this is not an allocator or a cache eviction
/// policy. Use GpuIndirectResources to enforce the aggregate upload gate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndirectBudget {
    environments: usize,
    lightmaps: usize,
    decoded_bytes: u64,
    texture_bytes: u64,
}

impl IndirectBudget {
    /// Environments counted.
    pub fn environments(&self) -> usize {
        self.environments
    }
    /// Lightmaps counted.
    pub fn lightmaps(&self) -> usize {
        self.lightmaps
    }
    /// Decoded bytes counted.
    pub fn decoded_bytes(&self) -> u64 {
        self.decoded_bytes
    }
    /// GPU texture bytes counted.
    pub fn texture_bytes(&self) -> u64 {
        self.texture_bytes
    }

    /// Count `data`, leaving the budget unchanged on error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) past the count or byte limit
    /// and [`Error::Overflow`](crate::Error::Overflow) if a byte total overflows.
    pub fn include_environment(&mut self, data: &EnvironmentData) -> Result<()> {
        let mut next = self.clone();
        next.environments += 1;
        ensure!(
            next.environments <= MAX_ENVIRONMENTS,
            "at most {MAX_ENVIRONMENTS} environments per indirect set"
        );
        next.add_bytes(data.decoded_bytes(), data.texture_bytes())?;
        *self = next;
        Ok(())
    }

    /// Count `data`, leaving the budget unchanged on error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) past the count or byte limit
    /// and [`Error::Overflow`](crate::Error::Overflow) if a byte total overflows.
    pub fn include_lightmap(&mut self, data: &RadianceImage) -> Result<()> {
        let mut next = self.clone();
        next.lightmaps += 1;
        ensure!(
            next.lightmaps <= MAX_LIGHTMAPS,
            "at most {MAX_LIGHTMAPS} lightmaps per indirect set"
        );
        next.add_bytes(data.decoded_bytes(), data.texture_bytes())?;
        *self = next;
        Ok(())
    }

    pub(crate) fn add_bytes(&mut self, decoded: u64, texture: u64) -> Result<()> {
        let decoded = self
            .decoded_bytes
            .checked_add(decoded)
            .ok_or(Error::Overflow("decoded indirect size"))?;
        let texture = self
            .texture_bytes
            .checked_add(texture)
            .ok_or(Error::Overflow("GPU indirect size"))?;
        ensure!(
            decoded <= MAX_RADIANCE_BYTES && texture <= MAX_RADIANCE_BYTES,
            "indirect decoded/GPU radiance budget exceeds {MAX_RADIANCE_BYTES} bytes"
        );
        self.decoded_bytes = decoded;
        self.texture_bytes = texture;
        Ok(())
    }
}
