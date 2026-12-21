//! The GPU side: `engine.post` (PostProcess stage) and `engine.tonemap`
//! (Tonemap stage).

mod post_feature;
mod tonemap_feature;

use super::lut::{Lut3d, f32_to_f16_bits};
use super::settings::MAX_BLOOM_MIPS;
use crate::context::FeatureSetup;
use crate::error::{Context, Result};
use crate::feature::{FeatureBody, FeatureRegistry, PipelineFeature};
use crate::pipeline::names;
use crate::shader::ShaderComposer;
use crate::targets::HDR_FORMAT;
use crate::view::ViewId;
use post_feature::PostFeature;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tonemap_feature::TonemapFeature;

/// Byte stride of one bloom pass's parameters in the shared uniform buffer.
const BLOOM_SLOT: u64 = 256;
const STATE_BYTES: u64 = 16;

/// Auto-exposure readbacks shared with [`crate::ScenePipeline`].
#[derive(Default)]
pub(crate) struct PostShared {
    pub readbacks: Mutex<HashMap<ViewId, wgpu::Buffer>>,
}

fn uniform(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn texture_entry(
    binding: u32,
    dimension: wgpu::TextureViewDimension,
    filterable: bool,
    stages: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: stages,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: dimension,
            multisampled: false,
        },
        count: None,
    }
}

fn buffer_entry(
    binding: u32,
    ty: wgpu::BufferBindingType,
    stages: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: stages,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn module(
    device: &wgpu::Device,
    composer: &ShaderComposer,
    label: &str,
    source: &str,
) -> Result<wgpu::ShaderModule> {
    let source = composer.compose(source)?;
    Ok(device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    }))
}

fn pipeline_layout(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    })
}

/// Inputs of [`fullscreen_pipeline`]: one fullscreen-triangle pass.
struct Fullscreen<'a> {
    label: &'a str,
    layout: &'a wgpu::BindGroupLayout,
    module: &'a wgpu::ShaderModule,
    /// Fragment entry point.
    fragment: &'a str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
}

fn fullscreen_pipeline(device: &wgpu::Device, desc: Fullscreen<'_>) -> wgpu::RenderPipeline {
    let Fullscreen {
        label,
        layout,
        module,
        fragment,
        format,
        blend,
    } = desc;
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout(device, layout)),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn mip_size(base: [u32; 2], level: u32) -> [u32; 2] {
    [(base[0] >> level).max(1), (base[1] >> level).max(1)]
}

/// The number of bloom mips that fit a half-resolution base of `base`.
fn mip_count(base: [u32; 2], requested: u32) -> u32 {
    let fit = 32 - base[0].max(base[1]).max(1).leading_zeros();
    requested.clamp(1, MAX_BLOOM_MIPS).min(fit)
}

fn dummy_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    dimension: wgpu::TextureDimension,
) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("engine post placeholder"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        texture.as_image_copy(),
        &[0u8; 8],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(8),
            rows_per_image: Some(1),
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    texture.create_view(&Default::default())
}

fn upload_lut(device: &wgpu::Device, queue: &wgpu::Queue, lut: &Lut3d) -> wgpu::TextureView {
    let n = lut.size;
    let extent = wgpu::Extent3d {
        width: n,
        height: n,
        depth_or_array_layers: n,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("engine colour grading LUT"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut bytes = Vec::with_capacity(lut.data.len() * 8);
    for rgb in &lut.data {
        for value in [rgb[0], rgb[1], rgb[2], 1.0] {
            bytes.extend_from_slice(&f32_to_f16_bits(value).to_le_bytes());
        }
    }
    queue.write_texture(
        texture.as_image_copy(),
        &bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(n * 8),
            rows_per_image: Some(n),
        },
        extent,
    );
    texture.create_view(&Default::default())
}

fn f32_bytes(values: &[[f32; 4]]) -> Vec<u8> {
    bytemuck::cast_slice(values).to_vec()
}

/// Replace the descriptor-only `engine.post` / `engine.tonemap` of the
/// built-in registry with their implementations and prepare them.
pub(crate) fn install(
    registry: &mut FeatureRegistry,
    setup: &FeatureSetup<'_>,
    shared: Arc<PostShared>,
) -> Result<()> {
    let features: [(&str, Box<dyn PipelineFeature>); 2] = [
        (names::POST, Box::new(PostFeature::new(shared))),
        (names::TONEMAP, Box::new(TonemapFeature::new())),
    ];
    for (name, mut feature) in features {
        crate::scoped(&setup.gpu.device, || Ok(feature.prepare(setup)?))
            .with_context(|| format!("preparing render feature {name}"))?;
        let registered = registry
            .features
            .iter_mut()
            .find(|r| r.descriptor.name == name)
            .with_context(|| format!("built-in feature {name} is not registered"))?;
        registered.body = FeatureBody::Owned(feature);
        registered.prepared = true;
    }
    Ok(())
}
