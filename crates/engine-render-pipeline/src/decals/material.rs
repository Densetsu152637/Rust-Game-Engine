//! The `engine.decals.material` pass (Opaque stage, before `engine.opaque`).
//!
//! Decals with a normal or roughness response are blended, in list order, into
//! the two layers of [`crate::targets::DecalMaterial`]. The built-in lit
//! material reads them (`engine_decal_surface`) before it is lit.

use super::pass::{DecalPass, DecalPassDescriptor, Prepass, texture_entry};
use super::{DecalTexture, PixelRect, plan};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{BoxResult, Context};
use crate::feature::{FeatureDescriptor, FeatureNeeds, PipelineFeature, Stage};
use crate::pipeline::names;
use crate::targets::DECAL_MATERIAL_FORMAT;
use crate::view::ViewId;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct DecalMaterialFeature {
    pass: Option<DecalPass>,
    /// One uniform buffer per view (a slot per decal).
    buffers: HashMap<ViewId, wgpu::Buffer>,
}

/// Registration data of `engine.decals.material`.
pub(crate) fn descriptor() -> FeatureDescriptor {
    FeatureDescriptor::new(names::DECALS_MATERIAL, Stage::Opaque)
        // After every prepass, which wrote the depth and the normals.
        .before(names::OPAQUE)
        .disabled_by_default()
        .needs(FeatureNeeds {
            normals: true,
            ..Default::default()
        })
}

/// Lays a decal over what the layer holds: the colour is weighted by the source
/// alpha, and the alpha keeps the weight left for the surface.
const OVER: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

impl PipelineFeature for DecalMaterialFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        descriptor()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        let layer = Some(wgpu::ColorTargetState {
            format: DECAL_MATERIAL_FORMAT,
            blend: Some(OVER),
            write_mask: wgpu::ColorWrites::ALL,
        });
        self.pass = Some(DecalPass::new(
            setup,
            &DecalPassDescriptor {
                label: "engine decal material",
                entry_point: "fs_material",
                extra: texture_entry(6, wgpu::TextureSampleType::Float { filterable: true }),
                targets: &[layer.clone(), layer],
            },
        )?);
        Ok(())
    }

    fn forget_view(&mut self, view: ViewId) {
        self.buffers.remove(&view);
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let view = ctx.view;
        let plan = plan(
            &view.decals,
            view.jittered_clip_from_world(),
            view.jittered_clip_from_world().inverse(),
            view.render_size,
        )?;
        let pass = self
            .pass
            .as_ref()
            .context("engine.decals.material was not prepared")?;
        let layers = ctx
            .io
            .targets
            .as_ref()
            .and_then(|targets| targets.decal_material.as_ref())
            .context("engine.decals.material has no target")?
            .layers
            .clone();
        let prepass = Prepass::new(ctx)?;
        let shared: &FeatureContext<'_> = ctx;
        let uniforms = self
            .buffers
            .entry(view.id)
            .or_insert_with(|| pass.uniforms(&shared.gpu.device));
        let draws: Vec<(PixelRect, wgpu::BindGroup)> = plan
            .items
            .iter()
            .filter(|item| item.material)
            .enumerate()
            .map(|(slot, item)| {
                let normal_map = match &view.decals[item.index].normal_texture {
                    DecalTexture::Texture(texture) => &texture.linear_view,
                    DecalTexture::None | DecalTexture::Missing => &pass.white.linear_view,
                };
                let extra = wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(normal_map),
                };
                let bind = pass.bind(shared, &prepass, (&*uniforms, slot), item, extra);
                (item.rect, bind)
            })
            .collect();
        // Cleared even without a draw: the lit material reads it this frame.
        let attachments = layers.each_ref().map(|view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })
        });
        let mut encoded = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("engine decal material"),
            color_attachments: &attachments,
            ..Default::default()
        });
        encoded.set_pipeline(&pass.pipeline);
        for (rect, bind) in &draws {
            encoded.set_scissor_rect(rect.x0, rect.y0, rect.width(), rect.height());
            encoded.set_bind_group(0, bind, &[]);
            encoded.draw(0..3, 0..1);
        }
        Ok(())
    }
}
