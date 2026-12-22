//! What both decal passes share: the bindings of `decals.wgsl`, the pipeline
//! and the per-decal uniform slots.

use super::{DECAL_UNIFORM_BYTES, DecalTexture, MAX_DECALS, PlannedDecal};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{Context, Result};
use crate::resources::GpuTexture;
use crate::shader::DECALS_WGSL;
use std::sync::Arc;

/// Device objects of one decal pass.
pub(super) struct DecalPass {
    layout: wgpu::BindGroupLayout,
    pub(super) pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    /// Bound where a decal has no texture; never sampled then.
    pub(super) white: Arc<GpuTexture>,
    stride: u64,
}

/// What distinguishes one decal pass from the other.
pub(super) struct DecalPassDescriptor<'a> {
    pub label: &'a str,
    pub entry_point: &'a str,
    /// The binding only this pass reads.
    pub extra: wgpu::BindGroupLayoutEntry,
    pub targets: &'a [Option<wgpu::ColorTargetState>],
}

/// The prepass textures every decal samples.
pub(super) struct Prepass {
    depth: wgpu::TextureView,
    normals: wgpu::TextureView,
}

impl Prepass {
    /// The scene depth and normals of the view in `ctx`.
    pub(super) fn new(ctx: &FeatureContext<'_>) -> Result<Self> {
        Ok(Self {
            depth: ctx.depth()?.view.clone(),
            normals: ctx
                .normals()
                .context("decals need the normals prepass")?
                .view
                .clone(),
        })
    }
}

/// A fragment texture binding.
pub(super) fn texture_entry(
    binding: u32,
    sample_type: wgpu::TextureSampleType,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// Bindings 1..=5 of `decals.wgsl`: depth, normals, uniform, colour texture and
/// sampler.
fn shared_entries() -> [wgpu::BindGroupLayoutEntry; 5] {
    let float = |filterable| wgpu::TextureSampleType::Float { filterable };
    [
        texture_entry(1, wgpu::TextureSampleType::Depth),
        texture_entry(2, float(false)),
        wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(DECAL_UNIFORM_BYTES),
            },
            count: None,
        },
        texture_entry(4, float(true)),
        wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
    ]
}

impl DecalPass {
    /// Compile the pass `desc` describes.
    pub(super) fn new(setup: &FeatureSetup<'_>, desc: &DecalPassDescriptor<'_>) -> Result<Self> {
        let device = &setup.gpu.device;
        let label = Some(desc.label);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label,
            entries: &[&shared_entries()[..], &[desc.extra]].concat(),
        });
        let source = setup.composer.compose(DECALS_WGSL)?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label,
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label,
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(desc.entry_point),
                compilation_options: Default::default(),
                targets: desc.targets,
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let white = GpuTexture::rgba8(
            device,
            &setup.gpu.queue,
            "engine decals white",
            [1, 1],
            &[255; 4],
        )?;
        let alignment = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(1);
        Ok(Self {
            layout,
            pipeline,
            sampler,
            white,
            stride: DECAL_UNIFORM_BYTES.div_ceil(alignment) * alignment,
        })
    }

    /// The uniforms of one view: a slot per decal.
    pub(super) fn uniforms(&self, device: &wgpu::Device) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("engine decals"),
            size: self.stride * MAX_DECALS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Upload `item` to `slot` of `uniforms` and bind it with its colour texture,
    /// the prepass textures and `extra`, the binding only this pass reads.
    pub(super) fn bind(
        &self,
        ctx: &FeatureContext<'_>,
        prepass: &Prepass,
        (uniforms, slot): (&wgpu::Buffer, usize),
        item: &PlannedDecal,
        extra: wgpu::BindGroupEntry<'_>,
    ) -> wgpu::BindGroup {
        let offset = slot as u64 * self.stride;
        ctx.gpu
            .queue
            .write_buffer(uniforms, offset, bytemuck::bytes_of(&item.uniform));
        let color = match &ctx.view.decals[item.index].texture {
            DecalTexture::Texture(texture) => &texture.view,
            DecalTexture::None | DecalTexture::Missing => &self.white.view,
        };
        ctx.gpu
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("engine decals"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&prepass.depth),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&prepass.normals),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: uniforms,
                            offset,
                            size: wgpu::BufferSize::new(DECAL_UNIFORM_BYTES),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(color),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    extra,
                ],
            })
    }
}
