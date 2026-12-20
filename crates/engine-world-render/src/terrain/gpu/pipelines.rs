//! Device objects of the terrain features: the bind group layout, the four render pipelines,
//! the samplers and the shadow-view index buffer.
use super::{Prepared, SHADER, TerrainInstance};
use engine_core::Result;
use engine_render_pipeline::{
    DEPTH_FORMAT, ENGINE_VERTEX_LAYOUT, FeatureSetup, HDR_FORMAT, MAX_SHADOWS, MOTION_FORMAT,
    NORMALS_FORMAT,
};

fn texture_entry(
    binding: u32,
    filterable: bool,
    visibility: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// One terrain pipeline: the patch vertex plus the per-node instance layout.
struct PipelineSpec<'a> {
    label: &'a str,
    vertex: &'a str,
    fragment: &'a str,
    /// Colour target, `None` for depth-only passes.
    format: Option<wgpu::TextureFormat>,
    depth_write: bool,
    cull: Option<wgpu::Face>,
    bias: wgpu::DepthBiasState,
}

fn pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    spec: PipelineSpec<'_>,
) -> wgpu::RenderPipeline {
    let instance = wgpu::vertex_attr_array![
        4 => Uint32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4
    ];
    let targets = [spec.format.map(wgpu::ColorTargetState::from)];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(spec.label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(spec.vertex),
            compilation_options: Default::default(),
            buffers: &[
                Some(ENGINE_VERTEX_LAYOUT),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<TerrainInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance,
                }),
            ],
        },
        primitive: wgpu::PrimitiveState {
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: spec.cull,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(spec.depth_write),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: spec.bias,
        }),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(spec.fragment),
            compilation_options: Default::default(),
            targets: if spec.format.is_some() { &targets } else { &[] },
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn uniform_entry(binding: u32, dynamic: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: wgpu::BufferSize::new(16),
        },
        count: None,
    }
}

/// The per-terrain bind group layout (uniform, heights, splats, holes, albedo, samplers).
fn terrain_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let both = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
    let fragment = wgpu::ShaderStages::FRAGMENT;
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("world.terrain"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: both,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            texture_entry(1, false, both),
            texture_entry(2, true, fragment),
            texture_entry(3, true, fragment),
            texture_entry(4, false, fragment),
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: fragment,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 6,
                visibility: fragment,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 7,
                visibility: fragment,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

/// The colour, normals, shadow and motion pipelines.
struct Pipelines {
    color: wgpu::RenderPipeline,
    normals: wgpu::RenderPipeline,
    shadow: wgpu::RenderPipeline,
    motion: wgpu::RenderPipeline,
}

fn pipelines(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    base: &wgpu::PipelineLayout,
    casting: &wgpu::PipelineLayout,
) -> Pipelines {
    let spec = |label, vertex, fragment, format| PipelineSpec {
        label,
        vertex,
        fragment,
        format,
        depth_write: true,
        cull: Some(wgpu::Face::Back),
        bias: Default::default(),
    };
    let color = pipeline(
        device,
        base,
        module,
        spec("world.terrain", "vs_main", "fs_main", Some(HDR_FORMAT)),
    );
    let normals = pipeline(
        device,
        base,
        module,
        spec(
            "world.terrain.normals",
            "vs_main",
            "fs_normals",
            Some(NORMALS_FORMAT),
        ),
    );
    let shadow = pipeline(
        device,
        casting,
        module,
        PipelineSpec {
            // Both faces: grazing light sees ridges from the side.
            cull: None,
            bias: wgpu::DepthBiasState {
                constant: 0,
                slope_scale: 1.0,
                clamp: 0.0,
            },
            ..spec("world.terrain.shadow", "vs_shadow", "fs_shadow", None)
        },
    );
    let motion = pipeline(
        device,
        base,
        module,
        PipelineSpec {
            // The colour pass wrote this surface's depth: test against it, write none.
            depth_write: false,
            ..spec(
                "world.terrain.motion",
                "vs_motion",
                "fs_motion",
                Some(MOTION_FORMAT),
            )
        },
    );
    Pipelines {
        color,
        normals,
        shadow,
        motion,
    }
}

/// The shadow-view index uniform: one 16-byte slot per shared shadow view, selected with a
/// dynamic offset. Returns the bind group, the slot stride and the buffer.
fn shadow_indices(
    setup: &FeatureSetup<'_>,
    layout: &wgpu::BindGroupLayout,
) -> (wgpu::BindGroup, u32, wgpu::Buffer) {
    let device = &setup.gpu.device;
    let cascade_stride = device.limits().min_uniform_buffer_offset_alignment.max(16);
    let cascade_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("world.terrain shadow indices"),
        size: u64::from(cascade_stride) * MAX_SHADOWS as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    for cascade in 0..MAX_SHADOWS as u32 {
        setup.gpu.queue.write_buffer(
            &cascade_buffer,
            u64::from(cascade * cascade_stride),
            bytemuck::cast_slice(&[cascade, 0, 0, 0]),
        );
    }
    let shadow_indices = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("world.terrain shadow indices"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 3,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &cascade_buffer,
                offset: 0,
                size: wgpu::BufferSize::new(16),
            }),
        }],
    });
    (shadow_indices, cascade_stride, cascade_buffer)
}

/// Creates every device object of the terrain features.
pub(super) fn prepared(setup: &FeatureSetup<'_>) -> Result<Prepared> {
    let device = &setup.gpu.device;
    let source = setup.composer.compose(SHADER)?;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("world.terrain"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layout = terrain_layout(device);
    let cascade_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("world.terrain shadow view index"),
        entries: &[uniform_entry(3, true)],
    });
    let layout_of = |groups: &[Option<&wgpu::BindGroupLayout>]| {
        device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world.terrain"),
            bind_group_layouts: groups,
            immediate_size: 0,
        })
    };
    let base = layout_of(&[Some(&setup.layouts.view), Some(&layout)]);
    let casting = layout_of(&[
        Some(&setup.layouts.view),
        Some(&layout),
        Some(&cascade_layout),
    ]);
    let Pipelines {
        color,
        normals,
        shadow,
        motion,
    } = pipelines(device, &module, &base, &casting);
    let clamp = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("world.terrain clamp"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let repeat = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("world.terrain repeat"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    });
    let (shadow_indices, shadow_index_stride, buffer) = shadow_indices(setup, &cascade_layout);
    Ok(Prepared {
        layout,
        color,
        normals,
        shadow,
        motion,
        clamp,
        repeat,
        shadow_indices,
        shadow_index_stride,
        _shadow_indices: buffer,
    })
}
