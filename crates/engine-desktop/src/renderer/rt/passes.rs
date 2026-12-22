//! The non-ray-query compute passes and the per-view textures.

use super::SHADER;
use crate::error::Result;
use engine_render_rt::Denoiser;
use wgpu::util::DeviceExt;

pub(super) struct Tex {
    pub(super) _texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
}

fn texture(device: &wgpu::Device, label: &str, size: [u32; 2], format: wgpu::TextureFormat) -> Tex {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    Tex {
        _texture: texture,
        view,
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Params {
    pub(super) matrix: [[f32; 4]; 4],
    pub(super) view_from_world: [[f32; 4]; 4],
    pub(super) size: [u32; 4],
    pub(super) values: [f32; 4],
}

/// The non-ray-query compute passes (created on any device).
pub(super) struct Passes {
    pub(super) gbuffer: (wgpu::ComputePipeline, wgpu::BindGroupLayout),
    pub(super) ssao: (wgpu::ComputePipeline, wgpu::BindGroupLayout),
    pub(super) blit: (wgpu::ComputePipeline, wgpu::BindGroupLayout),
}

impl Passes {
    pub(super) fn new(device: &wgpu::Device) -> Result<Self> {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("engine rt integration"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let tex = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let storage = |binding, format| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let uniform = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let float = wgpu::TextureSampleType::Float { filterable: false };
        let pipeline = |label: &str, entry: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            });
            (pipeline, layout)
        };
        Ok(Self {
            gbuffer: pipeline(
                "engine rt gbuffer",
                "gbuffer",
                &[
                    tex(0, wgpu::TextureSampleType::Depth),
                    tex(1, float),
                    storage(2, wgpu::TextureFormat::Rgba32Float),
                    uniform(3),
                ],
            ),
            ssao: pipeline(
                "engine rt ssao fallback",
                "ssao",
                &[
                    tex(4, float),
                    tex(5, float),
                    storage(6, wgpu::TextureFormat::Rgba16Float),
                    uniform(7),
                ],
            ),
            blit: pipeline(
                "engine rt blit",
                "blit",
                &[
                    tex(8, float),
                    storage(9, wgpu::TextureFormat::Rgba16Float),
                    uniform(10),
                ],
            ),
        })
    }
}

pub(super) fn dispatch(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    pass: &(wgpu::ComputePipeline, wgpu::BindGroupLayout),
    views: &[(u32, &wgpu::TextureView)],
    params: &Params,
    size: [u32; 2],
) {
    let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("engine rt pass params"),
        contents: bytemuck::bytes_of(params),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let uniform_binding = views.iter().map(|(b, _)| *b).max().unwrap_or(0) + 1;
    let mut entries: Vec<wgpu::BindGroupEntry<'_>> = views
        .iter()
        .map(|(binding, view)| wgpu::BindGroupEntry {
            binding: *binding,
            resource: wgpu::BindingResource::TextureView(view),
        })
        .collect();
    entries.push(wgpu::BindGroupEntry {
        binding: uniform_binding,
        resource: buffer.as_entire_binding(),
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("engine rt pass"),
        layout: &pass.1,
        entries: &entries,
    });
    let mut compute = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("engine rt pass"),
        timestamp_writes: None,
    });
    compute.set_pipeline(&pass.0);
    compute.set_bind_group(0, &group, &[]);
    compute.dispatch_workgroups(size[0].div_ceil(8), size[1].div_ceil(8), 1);
}

/// Per-view RT textures and denoisers (render size).
pub(super) struct ViewTargets {
    pub(super) size: [u32; 2],
    pub(super) position: Tex,
    /// Constant zero roughness: reflections trace the mirror direction and
    /// the lit shader applies the material roughness (cutoff and fade).
    pub(super) roughness: Tex,
    /// Kernel outputs: shadow and AO `R32Float`, reflection and GI `Rgba16Float`.
    pub(super) outputs: [Tex; 4],
    pub(super) denoisers: [Option<Denoiser>; 4],
    pub(super) gbuffer_serial: Option<u64>,
}

impl ViewTargets {
    pub(super) fn new(device: &wgpu::Device, size: [u32; 2]) -> Self {
        let scalar = wgpu::TextureFormat::R32Float;
        let color = wgpu::TextureFormat::Rgba16Float;
        Self {
            size,
            position: texture(
                device,
                "engine rt world positions",
                size,
                wgpu::TextureFormat::Rgba32Float,
            ),
            roughness: texture(device, "engine rt roughness", size, scalar),
            outputs: [
                texture(device, "engine rt shadow mask", size, scalar),
                texture(device, "engine rt ambient occlusion", size, scalar),
                texture(device, "engine rt reflections", size, color),
                texture(device, "engine rt diffuse gi", size, color),
            ],
            denoisers: [None, None, None, None],
            gbuffer_serial: None,
        }
    }
}
