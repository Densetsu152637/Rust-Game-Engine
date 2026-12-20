//! Device objects of `world.foliage`: bind group layouts, the mesh and impostor pipelines (colour
//! and shadow), the shadow-view index buffer, the sampler, the white texture and the impostor
//! quad.
use super::{FoliageInstance, Prepared, SHADER};
use engine_core::Result;
use engine_render_pipeline::{
    DEPTH_FORMAT, ENGINE_VERTEX_LAYOUT, EngineVertex, FeatureSetup, GpuMesh, GpuTexture,
    HDR_FORMAT, MAX_SHADOWS,
};
use std::sync::Arc;

fn pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    vertex: &str,
    shadow: bool,
) -> wgpu::RenderPipeline {
    let instance = wgpu::vertex_attr_array![4 => Float32x4, 5 => Float32x4, 6 => Float32x4];
    let color_targets = [Some(wgpu::ColorTargetState::from(HDR_FORMAT))];
    let targets = if shadow { &[][..] } else { &color_targets[..] };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(vertex),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(vertex),
            compilation_options: Default::default(),
            buffers: &[
                Some(ENGINE_VERTEX_LAYOUT),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<FoliageInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance,
                }),
            ],
        },
        primitive: wgpu::PrimitiveState {
            front_face: wgpu::FrontFace::Ccw,
            // Leaves and cards are seen from both sides.
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(if shadow { "fs_shadow" } else { "fs_main" }),
            compilation_options: Default::default(),
            targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// The per-type bind group layout (uniform, albedo texture, sampler).
fn type_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let both = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("world.foliage type"),
        entries: &[
            uniform_entry(0, both),
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

fn shadow_index_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("world.foliage shadow index"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(16),
            },
            count: None,
        }],
    })
}

/// The shadow-view index uniform: one 16-byte slot per shared shadow view, selected with a
/// dynamic offset. Returns the bind group, the slot stride and the buffer.
fn shadow_indices(
    setup: &FeatureSetup<'_>,
    layout: &wgpu::BindGroupLayout,
) -> (wgpu::BindGroup, u32, wgpu::Buffer) {
    let device = &setup.gpu.device;
    let shadow_index_stride = device.limits().min_uniform_buffer_offset_alignment.max(16);
    let shadow_index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("world.foliage shadow indices"),
        size: u64::from(shadow_index_stride) * MAX_SHADOWS as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    for index in 0..MAX_SHADOWS as u32 {
        setup.gpu.queue.write_buffer(
            &shadow_index_buffer,
            u64::from(index * shadow_index_stride),
            bytemuck::cast_slice(&[index, 0u32, 0, 0]),
        );
    }
    let shadow_indices = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("world.foliage shadow indices"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &shadow_index_buffer,
                offset: 0,
                size: wgpu::BufferSize::new(16),
            }),
        }],
    });
    (shadow_indices, shadow_index_stride, shadow_index_buffer)
}

/// The camera-facing impostor card: a 2 x 1 quad standing on the origin.
fn impostor_quad(device: &wgpu::Device) -> Result<Arc<GpuMesh>> {
    let vertex = |x: f32, y: f32| EngineVertex {
        position: [x, y, 0.0],
        uv: [(x + 1.0) * 0.5, 1.0 - y],
        color: [1.0; 4],
        normal: [0.0, 0.0, 1.0],
    };
    Ok(GpuMesh::from_engine_vertices(
        device,
        "world.foliage impostor quad",
        &[
            vertex(-1.0, 0.0),
            vertex(1.0, 0.0),
            vertex(1.0, 1.0),
            vertex(-1.0, 1.0),
        ],
        &[0, 1, 2, 0, 2, 3],
    )?)
}

/// Creates every device object of `world.foliage`.
pub(super) fn prepared(setup: &FeatureSetup<'_>) -> Result<Prepared> {
    let device = &setup.gpu.device;
    let source = setup.composer.compose(SHADER)?;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("world.foliage"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let type_layout = type_layout(device);
    let wind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("world.foliage wind"),
        entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX)],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("world.foliage"),
        bind_group_layouts: &[
            Some(&setup.layouts.view),
            Some(&type_layout),
            Some(&wind_layout),
        ],
        immediate_size: 0,
    });
    let shadow_index_layout = shadow_index_layout(device);
    let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("world.foliage.shadow"),
        bind_group_layouts: &[
            Some(&setup.layouts.view),
            Some(&type_layout),
            Some(&wind_layout),
            Some(&shadow_index_layout),
        ],
        immediate_size: 0,
    });
    let mesh = pipeline(device, &pipeline_layout, &module, "vs_mesh", false);
    let billboard = pipeline(device, &pipeline_layout, &module, "vs_billboard", false);
    let shadow_mesh = pipeline(device, &shadow_layout, &module, "vs_shadow_mesh", true);
    let shadow_billboard = pipeline(device, &shadow_layout, &module, "vs_shadow_billboard", true);
    let (shadow_indices, shadow_index_stride, shadow_index_buffer) =
        shadow_indices(setup, &shadow_index_layout);
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("world.foliage"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let white = GpuTexture::rgba8(
        device,
        &setup.gpu.queue,
        "world.foliage white",
        [1, 1],
        &[255; 4],
    )?;
    let quad = impostor_quad(device)?;
    Ok(Prepared {
        type_layout,
        wind_layout,
        mesh,
        billboard,
        shadow_mesh,
        shadow_billboard,
        shadow_indices,
        shadow_index_stride,
        _shadow_index_buffer: shadow_index_buffer,
        sampler,
        white,
        quad,
    })
}
