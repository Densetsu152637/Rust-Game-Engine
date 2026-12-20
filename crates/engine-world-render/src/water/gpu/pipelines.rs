//! Device objects of the water features: bind group layouts, the surface, shadow and
//! underwater pipelines, the shadow-view index buffer, the sampler, the placeholder textures
//! and the fog uniform.
use super::upload::{texture, upload};
use super::{FogUniform, Prepared, UNDERWATER_SHADER, WATER_SHADER};
use engine_core::Result;
use engine_render_pipeline::{
    DEPTH_FORMAT, ENGINE_VERTEX_LAYOUT, FeatureSetup, HDR_FORMAT, MAX_SHADOWS,
};

fn entry(
    binding: u32,
    ty: wgpu::BindingType,
    visibility: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    }
}
fn float_texture(filterable: bool) -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable },
        view_dimension: wgpu::TextureViewDimension::D2,
        multisampled: false,
    }
}
fn depth_texture() -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Depth,
        view_dimension: wgpu::TextureViewDimension::D2,
        multisampled: false,
    }
}
fn uniform() -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: None,
    }
}

/// The per-body layout (uniform, ocean displacement and normal, shore, scene colour and depth,
/// sampler) and the underwater fog layout (uniform, scene colour and depth).
fn layouts(device: &wgpu::Device) -> (wgpu::BindGroupLayout, wgpu::BindGroupLayout) {
    let both = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
    let fragment = wgpu::ShaderStages::FRAGMENT;
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("world.water"),
        entries: &[
            entry(0, uniform(), both),
            entry(1, float_texture(false), both),
            entry(2, float_texture(false), both),
            entry(3, float_texture(false), both),
            entry(4, float_texture(true), fragment),
            entry(5, depth_texture(), fragment),
            entry(
                6,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                fragment,
            ),
        ],
    });
    let fog_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("world.water.underwater"),
        entries: &[
            entry(0, uniform(), fragment),
            entry(1, float_texture(false), fragment),
            entry(2, depth_texture(), fragment),
        ],
    });
    (layout, fog_layout)
}

fn water_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("world.water"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(ENGINE_VERTEX_LAYOUT)],
        },
        primitive: wgpu::PrimitiveState {
            front_face: wgpu::FrontFace::Ccw,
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
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(HDR_FORMAT.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn shadow_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("world.water.shadow"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_shadow"),
            compilation_options: Default::default(),
            buffers: &[Some(ENGINE_VERTEX_LAYOUT)],
        },
        primitive: wgpu::PrimitiveState {
            front_face: wgpu::FrontFace::Ccw,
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
            entry_point: Some("fs_shadow"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn underwater_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("world.water.underwater"),
        layout: Some(layout),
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
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(HDR_FORMAT.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn shadow_index_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("world.water shadow index"),
        entries: &[entry(
            0,
            wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(16),
            },
            wgpu::ShaderStages::VERTEX,
        )],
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
        label: Some("world.water shadow indices"),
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
        label: Some("world.water shadow indices"),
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

/// 1 x 1 placeholders: ocean frame (rgba), shore grid (rg), depth and scene colour.
struct Blanks {
    rgba: wgpu::Texture,
    rg: wgpu::Texture,
    depth: wgpu::Texture,
    color: wgpu::Texture,
}

fn blanks(setup: &FeatureSetup<'_>) -> Blanks {
    let rgba = texture(
        setup.gpu,
        "world.water blank",
        [1, 1],
        wgpu::TextureFormat::Rgba32Float,
    );
    upload(
        setup.gpu,
        &rgba,
        [1, 1],
        16,
        bytemuck::cast_slice(&[0.0f32, 0.0, 0.0, 1.0]),
    );
    let rg = texture(
        setup.gpu,
        "world.water blank shore",
        [1, 1],
        wgpu::TextureFormat::Rg32Float,
    );
    upload(
        setup.gpu,
        &rg,
        [1, 1],
        8,
        bytemuck::cast_slice(&[1.0f32, 0.0]),
    );
    let depth = texture(setup.gpu, "world.water blank depth", [1, 1], DEPTH_FORMAT);
    let color = texture(
        setup.gpu,
        "world.water blank color",
        [1, 1],
        wgpu::TextureFormat::Rgba8Unorm,
    );
    Blanks {
        rgba,
        rg,
        depth,
        color,
    }
}

/// Creates every device object of the water features.
pub(super) fn prepared(setup: &FeatureSetup<'_>) -> Result<Prepared> {
    let device = &setup.gpu.device;
    let (layout, fog_layout) = layouts(device);
    let module = |label: &str, source: &str| -> Result<wgpu::ShaderModule> {
        let source = setup.composer.compose(source)?;
        Ok(device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        }))
    };
    let water_module = module("world.water", WATER_SHADER)?;
    let fog_module = module("world.water.underwater", UNDERWATER_SHADER)?;
    let water_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("world.water"),
        bind_group_layouts: &[Some(&setup.layouts.view), Some(&layout)],
        immediate_size: 0,
    });
    let water = water_pipeline(device, &water_layout, &water_module);
    let shadow_index_layout = shadow_index_layout(device);
    let shadow_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("world.water.shadow"),
        bind_group_layouts: &[
            Some(&setup.layouts.view),
            Some(&layout),
            Some(&shadow_index_layout),
        ],
        immediate_size: 0,
    });
    let shadow = shadow_pipeline(device, &shadow_pipeline_layout, &water_module);
    let (shadow_indices, shadow_index_stride, shadow_index_buffer) =
        shadow_indices(setup, &shadow_index_layout);
    let fog_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("world.water.underwater"),
        bind_group_layouts: &[Some(&setup.layouts.view), Some(&fog_layout)],
        immediate_size: 0,
    });
    let underwater = underwater_pipeline(device, &fog_pipeline_layout, &fog_module);
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("world.water"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let blanks = blanks(setup);
    let fog_uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("world.water.underwater"),
        size: std::mem::size_of::<FogUniform>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    Ok(Prepared {
        layout,
        fog_layout,
        water,
        shadow,
        shadow_indices,
        shadow_index_stride,
        _shadow_index_buffer: shadow_index_buffer,
        underwater,
        sampler,
        blank_rgba: blanks.rgba,
        blank_rg: blanks.rg,
        blank_color: blanks.color,
        blank_depth: blanks.depth,
        fog_uniform,
    })
}
