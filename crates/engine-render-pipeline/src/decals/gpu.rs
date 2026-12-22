//! The `engine.decals` pass (OpaqueEffects stage).
//!
//! The scene colour is copied once to the stage destination. Each decal then
//! draws a scissored fullscreen triangle into the destination, reading the
//! previous result from the source, and copies its screen rectangle back to
//! the source so the next decal sees it. Both textures hold the final image
//! afterwards.

use super::material::DecalMaterialFeature;
use super::pass::{DecalPass, DecalPassDescriptor, Prepass, texture_entry};
use super::{DecalReport, PlannedDecal, plan};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{BoxResult, Context, Result};
use crate::feature::{FeatureBody, FeatureDescriptor, FeatureNeeds, FeatureRegistry};
use crate::feature::{PipelineFeature, Stage};
use crate::pipeline::names;
use crate::targets::HDR_FORMAT;
use crate::view::ViewId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Reports shared with [`crate::ScenePipeline`].
#[derive(Default)]
pub(crate) struct DecalShared {
    /// The last report of each view.
    pub reports: Mutex<HashMap<ViewId, DecalReport>>,
}

pub(crate) struct DecalFeature {
    shared: Arc<DecalShared>,
    pass: Option<DecalPass>,
    /// One uniform buffer per view (a slot per decal).
    buffers: HashMap<ViewId, wgpu::Buffer>,
}

impl DecalFeature {
    pub fn new(shared: Arc<DecalShared>) -> Self {
        Self {
            shared,
            pass: None,
            buffers: HashMap::new(),
        }
    }
}

pub(crate) fn descriptor() -> FeatureDescriptor {
    FeatureDescriptor::new(names::DECALS, Stage::OpaqueEffects)
        // Decals decorate the lit colour before SSR reflects it.
        .before(names::SSR)
        .disabled_by_default()
        .needs(FeatureNeeds {
            normals: true,
            ..Default::default()
        })
}

fn region_copy(texture: &wgpu::Texture, origin: wgpu::Origin3d) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin,
        aspect: wgpu::TextureAspect::All,
    }
}

impl PipelineFeature for DecalFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        descriptor()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        self.pass = Some(DecalPass::new(
            setup,
            &DecalPassDescriptor {
                label: "engine decals",
                entry_point: "fs_main",
                extra: texture_entry(0, wgpu::TextureSampleType::Float { filterable: false }),
                targets: &[Some(HDR_FORMAT.into())],
            },
        )?);
        Ok(())
    }

    fn forget_view(&mut self, view: ViewId) {
        self.buffers.remove(&view);
        if let Ok(mut reports) = self.shared.reports.lock() {
            reports.remove(&view);
        }
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let view = ctx.view;
        let render_size = view.render_size;
        let plan = plan(
            &view.decals,
            view.jittered_clip_from_world(),
            view.jittered_clip_from_world().inverse(),
            render_size,
        )?;
        if let Ok(mut reports) = self.shared.reports.lock() {
            reports.insert(view.id, plan.report);
        }
        let items: Vec<&PlannedDecal> = plan.items.iter().filter(|item| item.color).collect();
        if items.is_empty() {
            return Ok(());
        }
        let pass = self
            .pass
            .as_ref()
            .context("engine.decals was not prepared")?;
        let prepass = Prepass::new(ctx)?;
        let source_texture = ctx.scene_color()?.texture.clone();
        let (source, destination) = ctx.opaque_effect_io()?;
        let destination_texture = ctx.scene_color()?.texture.clone();
        let full = wgpu::Extent3d {
            width: render_size[0],
            height: render_size[1],
            depth_or_array_layers: 1,
        };
        ctx.encoder.copy_texture_to_texture(
            source_texture.as_image_copy(),
            destination_texture.as_image_copy(),
            full,
        );
        let uniforms = self
            .buffers
            .entry(view.id)
            .or_insert_with(|| pass.uniforms(&ctx.gpu.device));
        for (slot, item) in items.into_iter().enumerate() {
            let extra = wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&source),
            };
            let bind = pass.bind(ctx, &prepass, (&*uniforms, slot), item, extra);
            let rect = item.rect;
            {
                let mut encoded = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("engine decal"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &destination,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                encoded.set_scissor_rect(rect.x0, rect.y0, rect.width(), rect.height());
                encoded.set_pipeline(&pass.pipeline);
                encoded.set_bind_group(0, &bind, &[]);
                encoded.draw(0..3, 0..1);
            }
            // Keep the source current for the next decal.
            let region = wgpu::Origin3d {
                x: rect.x0,
                y: rect.y0,
                z: 0,
            };
            ctx.encoder.copy_texture_to_texture(
                region_copy(&destination_texture, region),
                region_copy(&source_texture, region),
                wgpu::Extent3d {
                    width: rect.width(),
                    height: rect.height(),
                    depth_or_array_layers: 1,
                },
            );
        }
        Ok(())
    }
}

/// Replace the descriptor-only decal features of the built-in registry with
/// their implementations and prepare them.
pub(crate) fn install(
    registry: &mut FeatureRegistry,
    setup: &FeatureSetup<'_>,
    shared: Arc<DecalShared>,
) -> Result<()> {
    let features: [(&str, Box<dyn PipelineFeature>); 2] = [
        (names::DECALS, Box::new(DecalFeature::new(shared))),
        (
            names::DECALS_MATERIAL,
            Box::new(DecalMaterialFeature::default()),
        ),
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
