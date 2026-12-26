//! The shaded billboard pipelines: soft fade, texture and lighting, for emitters
//! that use any of them. Every other emitter keeps the plain pipelines.

use super::bindings::{render_pipeline, texture_entry, uniform_entry};
use super::{ParticleBlend, ParticleEmitter};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::Result;
use crate::resources::GpuTexture;
use crate::targets::{DEPTH_FORMAT, Target};
use std::sync::Arc;

/// Bytes of the `Shading` uniform: one `vec4<f32>`.
pub(super) const SHADING_BYTES: u64 = 16;

/// Whether `emitter` needs the shaded pipelines.
pub(super) fn is_shaded(emitter: &ParticleEmitter) -> bool {
    emitter.soft_distance > 0.0 || emitter.texture.is_some() || emitter.lit
}

/// `Shading.params` of `emitter`. Without `soft` the fade is off.
pub(super) fn shading_params(emitter: &ParticleEmitter, soft: bool) -> [f32; 4] {
    let flag = |on: bool| if on { 1.0 } else { 0.0 };
    [
        if soft { emitter.soft_distance } else { 0.0 },
        flag(emitter.texture.is_some()),
        flag(emitter.lit),
        0.0,
    ]
}

/// Pipelines and shared resources of the shaded billboards.
pub(super) struct Shade {
    layout: wgpu::BindGroupLayout,
    pub(super) reduced: super::resolution::Reduced,
    alpha: wgpu::RenderPipeline,
    additive: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    /// Bound for emitters without a texture; its colour is not used.
    white: Arc<GpuTexture>,
    /// Bound for emitters that do not fade; never read.
    no_depth: Target,
    /// Whether the adapter samples a depth texture that is also the attachment.
    samples_depth: bool,
}

impl Shade {
    /// Pipelines over the plain `draw_layout` (group 1) and the draw shader `module`.
    pub fn new(
        setup: &FeatureSetup<'_>,
        draw_layout: &wgpu::BindGroupLayout,
        module: &wgpu::ShaderModule,
    ) -> Result<Self> {
        let device = &setup.gpu.device;
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine particles shading"),
            entries: &[
                uniform_entry(0, fragment, SHADING_BYTES, false),
                texture_entry(
                    1,
                    fragment,
                    wgpu::TextureSampleType::Float { filterable: true },
                ),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: fragment,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture_entry(3, fragment, wgpu::TextureSampleType::Depth),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("engine particles shaded"),
            bind_group_layouts: &[Some(&setup.layouts.view), Some(draw_layout), Some(&layout)],
            immediate_size: 0,
        });
        let entries = ["vs_shaded", "fs_shaded"];
        let pipeline = |blend| {
            render_pipeline(
                device,
                Some(&pipeline_layout),
                module,
                entries,
                blend,
                Some(DEPTH_FORMAT),
            )
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("engine particles"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let white = GpuTexture::rgba8(
            device,
            &setup.gpu.queue,
            "engine particles white",
            [1, 1],
            &[255; 4],
        )?;
        let no_depth = Target::new(
            device,
            "engine particles no depth",
            [1, 1],
            DEPTH_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        Ok(Self {
            alpha: pipeline(ParticleBlend::Alpha),
            additive: pipeline(ParticleBlend::Additive),
            reduced: super::resolution::Reduced::new(pipeline_layout, module.clone()),
            layout,
            sampler,
            white,
            no_depth,
            samples_depth: setup
                .gpu
                .adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::READ_ONLY_DEPTH_STENCIL),
        })
    }

    pub fn pipeline(&self, blend: ParticleBlend) -> &wgpu::RenderPipeline {
        match blend {
            ParticleBlend::Alpha => &self.alpha,
            ParticleBlend::Additive => &self.additive,
        }
    }

    /// Whether `emitter` fades against scene depth on this adapter.
    pub fn is_soft(&self, emitter: &ParticleEmitter) -> bool {
        self.samples_depth && emitter.soft_distance > 0.0
    }

    /// The group of `emitter` with its `shading` uniform, over `scene_depth`.
    pub fn bind_group(
        &self,
        device: &wgpu::Device,
        emitter: &ParticleEmitter,
        shading: &wgpu::Buffer,
        scene_depth: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let texture = emitter.texture.as_ref().map_or(&self.white, |t| &t.0);
        let depth = if self.is_soft(emitter) {
            scene_depth
        } else {
            &self.no_depth.view
        };
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("engine particles shading"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: shading.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&texture.view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
            ],
        })
    }
}

/// [`FeatureContext::scene_pass`] with read-only depth, so the pass can also sample
/// it. Pipelines used in it must not write depth.
pub(super) fn sampled_depth_pass(
    ctx: &mut FeatureContext<'_>,
    label: &str,
) -> Result<wgpu::RenderPass<'static>> {
    let (hdr, depth) = (ctx.scene_color()?.view.clone(), ctx.depth()?.view.clone());
    let pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &hdr,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        ..Default::default()
    });
    Ok(pass.forget_lifetime())
}
