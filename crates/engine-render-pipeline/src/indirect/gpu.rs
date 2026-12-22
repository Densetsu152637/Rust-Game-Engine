use super::{BrdfLut, DiffusePolynomial, EnvironmentData, IndirectBudget, RadianceImage};
use crate::error::{Error, Result, ensure};
use crate::post::lut::f32_to_f16_bits;
use engine_render_wgpu::GpuContext;
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_RESOURCE_ID: AtomicU64 = AtomicU64::new(1);

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Of lightmaps that come as RGB9E5 words.
const PACKED_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgb9e5Ufloat;
const USAGE: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING
    .union(wgpu::TextureUsages::COPY_DST)
    .union(wgpu::TextureUsages::COPY_SRC);

/// Checks the resources this module actually creates, not a future material
/// layout. [`GpuIndirectResources::prepare`] checks the format of RGB9E5 lightmaps
/// only when it gets one. Errors are explicit; callers may report a constant-ambient fallback.
/// No optional device feature is silently requested after device creation.
///
/// # Errors
///
/// Returns [`Error::Invalid`](crate::Error::Invalid) if the adapter or device lacks
/// a required capability.
pub fn check_capabilities(gpu: &GpuContext) -> Result<()> {
    check_format(gpu, FORMAT)?;
    ensure!(
        gpu.device.limits().max_texture_array_layers >= 6,
        "indirect unavailable: device needs six cube texture layers"
    );
    Ok(())
}

fn check_format(gpu: &GpuContext, format: wgpu::TextureFormat) -> Result<()> {
    let features = gpu.adapter.get_texture_format_features(format);
    ensure!(
        features.allowed_usages.contains(USAGE)
            && features
                .flags
                .contains(wgpu::TextureFormatFeatureFlags::FILTERABLE),
        "indirect unavailable: adapter needs filterable {format:?} with sampled/copy usages"
    );
    Ok(())
}

/// An uploaded radiance image.
#[derive(Debug)]
pub struct GpuRadianceImage {
    id: u64,
    /// The texture.
    pub texture: wgpu::Texture,
    /// Its default view.
    pub view: wgpu::TextureView,
}
impl GpuRadianceImage {
    /// Process-unique id.
    pub fn id(&self) -> u64 {
        self.id
    }
}

/// An uploaded environment cube and its diffuse polynomial.
#[derive(Debug)]
pub struct GpuEnvironment {
    id: u64,
    /// Six D2 layers in +X,-X,+Y,-Y,+Z,-Z order, with a complete mip chain.
    pub texture: wgpu::Texture,
    /// Cube view.
    pub view: wgpu::TextureView,
    /// Diffuse radiance polynomial.
    pub diffuse: DiffusePolynomial,
}

/// The uploaded BRDF lookup table.
#[derive(Debug)]
pub struct GpuBrdfLut {
    id: u64,
    /// R=A, G=B, B=0, A=1. Coordinates: x=NdotV, y=roughness.
    pub texture: wgpu::Texture,
    /// Its default view.
    pub view: wgpu::TextureView,
}

/// One bounded immutable prepared set. Share its resources across views and
/// resize; rebuild only when source data changes. There is no implicit cache,
/// camera exposure, material binding, or temporal state here.
pub struct GpuIndirectResources {
    device: wgpu::Device,
    /// Environments, in input order.
    pub environments: Vec<GpuEnvironment>,
    /// Lightmaps, in input order.
    pub lightmaps: Vec<GpuRadianceImage>,
    /// The split-sum BRDF table.
    pub brdf: GpuBrdfLut,
    /// Linear clamp sampler for all of them.
    pub sampler: wgpu::Sampler,
    /// What the set counts against the budget.
    pub budget: IndirectBudget,
}

impl GpuIndirectResources {
    pub(crate) fn device(&self) -> &wgpu::Device {
        &self.device
    }
    /// Validate the ENTIRE set before creating or uploading anything. Successful
    /// return means resources/uploads were issued, not that GPU work completed.
    /// Readback or the host's normal error handling establishes that separately.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for missing capabilities, a
    /// count, byte or texture size over its limit, [`Error::Overflow`](crate::Error::Overflow)
    /// if a byte total overflows, and an error if the device reports a failed upload.
    pub fn prepare(
        gpu: &GpuContext,
        environments: &[EnvironmentData],
        lightmaps: &[RadianceImage],
        brdf: &BrdfLut,
    ) -> Result<Self> {
        check_capabilities(gpu)?;
        let mut budget = IndirectBudget::default();
        let max = gpu.device.limits().max_texture_dimension_2d;
        for data in environments {
            budget.include_environment(data)?;
            ensure!(
                data.edge() <= max,
                "environment exceeds device texture dimension limit {max}"
            );
        }
        for data in lightmaps {
            budget.include_lightmap(data)?;
            ensure!(
                data.size().iter().all(|&n| n <= max),
                "lightmap exceeds device texture dimension limit {max}"
            );
        }
        if lightmaps.iter().any(|data| data.rgb9e5().is_some()) {
            check_format(gpu, PACKED_FORMAT)?;
        }
        ensure!(
            brdf.size() <= max,
            "BRDF LUT exceeds device texture dimension limit {max}"
        );
        let lut_bytes = u64::from(brdf.size()) * u64::from(brdf.size()) * 8;
        budget.add_bytes(lut_bytes, lut_bytes)?;
        let environments = environments
            .iter()
            .enumerate()
            .map(|(index, data)| upload_environment(gpu, index, data))
            .collect();
        let lightmaps = lightmaps
            .iter()
            .enumerate()
            .map(|(index, data)| upload_lightmap(gpu, index, data))
            .collect();
        let texture = texture(gpu, "indirect BRDF LUT", [brdf.size(); 2], 1, 1, FORMAT);
        write(
            gpu,
            &texture,
            0,
            0,
            [brdf.size(); 2],
            brdf.values().iter().map(|p| [p[0], p[1], 0.0, 1.0]),
        );
        let view = texture.create_view(&Default::default());
        let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("indirect linear clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        gpu.check_errors().map_err(Error::external)?;
        Ok(Self {
            device: gpu.device.clone(),
            environments,
            lightmaps,
            brdf: GpuBrdfLut {
                id: NEXT_RESOURCE_ID.fetch_add(1, Ordering::Relaxed),
                texture,
                view,
            },
            sampler,
            budget,
        })
    }
}

/// Upload every mip and face of one validated environment.
fn upload_environment(gpu: &GpuContext, index: usize, data: &EnvironmentData) -> GpuEnvironment {
    let texture = texture(
        gpu,
        &format!("indirect environment {index}"),
        [data.edge(); 2],
        6,
        data.mips().len() as u32,
        FORMAT,
    );
    for (mip, faces) in data.mips().iter().enumerate() {
        for (face, image) in faces.iter().enumerate() {
            write(
                gpu,
                &texture,
                mip as u32,
                face as u32,
                image.size(),
                image.pixels().iter().map(|p| [p[0], p[1], p[2], 1.0]),
            );
        }
    }
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::Cube),
        ..Default::default()
    });
    GpuEnvironment {
        id: NEXT_RESOURCE_ID.fetch_add(1, Ordering::Relaxed),
        texture,
        view,
        diffuse: data.diffuse().clone(),
    }
}

/// Upload one validated lightmap. Both formats sample as filterable floats, so the bind group
/// layout and the shader are the same.
fn upload_lightmap(gpu: &GpuContext, index: usize, data: &RadianceImage) -> GpuRadianceImage {
    let label = format!("indirect lightmap {index}");
    let size = data.size();
    let texture = if let Some(words) = data.rgb9e5() {
        let texture = texture(gpu, &label, size, 1, 1, PACKED_FORMAT);
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        write_bytes(gpu, &texture, 0, 0, size, &bytes);
        texture
    } else {
        let texture = texture(gpu, &label, size, 1, 1, FORMAT);
        let pixels = data.pixels().iter().map(|p| [p[0], p[1], p[2], 1.0]);
        write(gpu, &texture, 0, 0, size, pixels);
        texture
    };
    let view = texture.create_view(&Default::default());
    GpuRadianceImage {
        id: NEXT_RESOURCE_ID.fetch_add(1, Ordering::Relaxed),
        texture,
        view,
    }
}

fn texture(
    gpu: &GpuContext,
    label: &str,
    size: [u32; 2],
    layers: u32,
    mips: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: layers,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: USAGE,
        view_formats: &[],
    })
}

fn write(
    gpu: &GpuContext,
    texture: &wgpu::Texture,
    mip: u32,
    layer: u32,
    size: [u32; 2],
    pixels: impl Iterator<Item = [f32; 4]>,
) {
    let bytes: Vec<u8> = pixels
        .flat_map(|pixel| {
            pixel
                .into_iter()
                .flat_map(|v| f32_to_f16_bits(v).to_le_bytes())
        })
        .collect();
    write_bytes(gpu, texture, mip, layer, size, &bytes);
}

/// Writes one layer of a mip from tightly packed `bytes`.
fn write_bytes(
    gpu: &GpuContext,
    texture: &wgpu::Texture,
    mip: u32,
    layer: u32,
    size: [u32; 2],
    bytes: &[u8],
) {
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: mip,
            origin: wgpu::Origin3d {
                x: 0,
                y: 0,
                z: layer,
            },
            aspect: wgpu::TextureAspect::All,
        },
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bytes.len() as u32 / size[1]),
            rows_per_image: Some(size[1]),
        },
        wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
    );
}

impl GpuEnvironment {
    /// Process-unique id.
    pub fn id(&self) -> u64 {
        self.id
    }
}
impl GpuBrdfLut {
    /// Process-unique id.
    pub fn id(&self) -> u64 {
        self.id
    }
}
