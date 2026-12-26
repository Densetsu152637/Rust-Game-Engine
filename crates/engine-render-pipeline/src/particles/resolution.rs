//! Scratch colour and pipelines shared by successive groups and views.

use super::bindings::render_pipeline;
use super::{ParticleBlend, ParticleBudget, ParticleEmitter};
use crate::context::FeatureContext;
use crate::error::Result;
use crate::targets::{HDR_FORMAT, Target};
use std::sync::OnceLock;

const COMPOSITE: &str = include_str!("../wgsl/particles_composite.wgsl");

pub(super) fn compatible(
    emitter: &ParticleEmitter,
    budget: Option<&ParticleBudget>,
    samples_depth: bool,
    size: [u32; 2],
) -> bool {
    samples_depth
        && emitter.soft_distance > 0.0
        && emitter.blend == ParticleBlend::Alpha
        && size.into_iter().all(|n| n >= 2 && n.is_multiple_of(2))
        && budget.is_some_and(|b| b.cosmetics.contains_key(&emitter.id))
}

pub(super) struct Reduced {
    layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    pipelines: OnceLock<Pipelines>,
}

struct Pipelines {
    draw: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
}

impl Reduced {
    pub(super) fn new(layout: wgpu::PipelineLayout, shader: wgpu::ShaderModule) -> Self {
        Self {
            layout,
            shader,
            pipelines: OnceLock::new(),
        }
    }

    fn pipelines(&self, device: &wgpu::Device) -> &Pipelines {
        self.pipelines.get_or_init(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("particle composite"),
                source: wgpu::ShaderSource::Wgsl(COMPOSITE.into()),
            });
            let draw = render_pipeline(
                device,
                Some(&self.layout),
                &self.shader,
                ["vs_shaded", "fs_half"],
                ParticleBlend::Alpha,
                None,
            );
            let composite = render_pipeline(
                device,
                None,
                &shader,
                ["vs", "fs"],
                ParticleBlend::Alpha,
                None,
            );
            Pipelines { draw, composite }
        })
    }
}

pub(super) struct Layer<'a> {
    pipelines: &'a Pipelines,
    target: &'a Target,
}

impl<'a> Layer<'a> {
    pub(super) fn prepare(
        reduced: &'a Reduced,
        device: &wgpu::Device,
        scratch: &'a mut Option<Target>,
        render_size: [u32; 2],
    ) -> Self {
        let size = render_size.map(|n| n / 2);
        if scratch.as_ref().is_some_and(|t| t.size() != size) {
            *scratch = None;
        }
        let target = scratch.get_or_insert_with(|| {
            Target::new(
                device,
                "particle half resolution",
                size,
                HDR_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            )
        });
        Self {
            pipelines: reduced.pipelines(device),
            target,
        }
    }

    pub(super) fn begin(&self, encoder: &mut wgpu::CommandEncoder) -> wgpu::RenderPass<'static> {
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let mut pass = color_pass(encoder, &self.target.view, clear);
        pass.set_pipeline(&self.pipelines.draw);
        pass
    }

    pub(super) fn composite(
        &self,
        device: &wgpu::Device,
        ctx: &mut FeatureContext<'_>,
        depth: &wgpu::TextureView,
    ) -> Result<()> {
        let pipeline = &self.pipelines.composite;
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("particle reconstruction"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.target.view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
            ],
        });
        let destination = ctx.scene_color()?.view.clone();
        let mut pass = color_pass(ctx.encoder, &destination, wgpu::LoadOp::Load);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

fn color_pass(
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'static> {
    encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("particle layer"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        })
        .forget_lifetime()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconstruct_shader_validates() {
        crate::shader::validate_wgsl(COMPOSITE).unwrap();
    }

    #[test]
    fn missing_depth_odd_views_and_incompatible_draws_stay_sharp() {
        let mut smoke = ParticleEmitter {
            soft_distance: 0.25,
            ..Default::default()
        };
        let budget = ParticleBudget {
            batch: false,
            pixels: u64::MAX,
            cosmetics: [(smoke.id.clone(), 1)].into(),
        };
        let selected = Some(&budget);
        let size = [32, 64];
        assert!(compatible(&smoke, selected, true, size));
        assert!(!compatible(&smoke, selected, false, size));
        assert!(!compatible(&smoke, selected, true, [32, 63]));
        assert!(!compatible(&smoke, None, true, size));
        smoke.blend = ParticleBlend::Additive;
        assert!(!compatible(&smoke, selected, true, size));
        smoke.blend = ParticleBlend::Alpha;
        smoke.soft_distance = 0.0;
        assert!(!compatible(&smoke, selected, true, size));
        smoke.id = "warning".into();
        smoke.soft_distance = 0.25;
        assert!(!compatible(&smoke, selected, true, size));
    }
}
