//! `engine.tonemap` (Tonemap stage).

use super::{
    Fullscreen, buffer_entry, f32_bytes, fullscreen_pipeline, module, texture_entry, uniform,
};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{BoxResult, Context};
use crate::feature::{FeatureDescriptor, PipelineFeature, Stage};
use crate::pipeline::names;
use crate::shader::POST_OUTPUT_WGSL;
use crate::view::ViewId;
use std::collections::{HashMap, HashSet};

/// `engine.tonemap`: tonemap, vignette, grain and the sRGB encode.
pub(crate) struct TonemapFeature {
    layout: Option<wgpu::BindGroupLayout>,
    module: Option<wgpu::ShaderModule>,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    views: HashMap<ViewId, (wgpu::Buffer, u32)>,
    pending: HashSet<ViewId>,
}

impl TonemapFeature {
    pub fn new() -> Self {
        Self {
            layout: None,
            module: None,
            pipelines: HashMap::new(),
            views: HashMap::new(),
            pending: HashSet::new(),
        }
    }
}

impl PipelineFeature for TonemapFeature {
    fn forget_view(&mut self, view: ViewId) {
        self.views.remove(&view);
        self.pending.remove(&view);
    }
    fn reset_history(&mut self, view: ViewId) {
        self.pending.remove(&view);
    }
    fn finish_scene(&mut self, view: ViewId, _evaluation_id: u64) {
        if self.pending.remove(&view)
            && let Some((_, frame)) = self.views.get_mut(&view)
        {
            *frame = frame.wrapping_add(1) % 65_536;
        }
    }
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(names::TONEMAP, Stage::Tonemap)
            .after(names::OUTPUT)
            .disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        let device = &setup.gpu.device;
        self.layout = Some(
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("engine tonemap"),
                entries: &[
                    texture_entry(
                        0,
                        wgpu::TextureViewDimension::D2,
                        false,
                        wgpu::ShaderStages::FRAGMENT,
                    ),
                    buffer_entry(
                        1,
                        wgpu::BufferBindingType::Uniform,
                        wgpu::ShaderStages::FRAGMENT,
                    ),
                ],
            }),
        );
        self.module = Some(module(
            device,
            setup.composer,
            "engine tonemap",
            POST_OUTPUT_WGSL,
        )?);
        Ok(())
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let settings = ctx.view.post.clone().unwrap_or_default();
        settings.validate()?;
        let device = ctx.gpu.device.clone();
        let hdr = ctx.hdr_input()?;
        let output = ctx.output()?.clone();
        let layout = self.layout.as_ref().context("tonemap layout")?;
        let module = self.module.as_ref().context("tonemap shader")?;
        let pipeline = match self.pipelines.get(&output.format) {
            Some(pipeline) => pipeline.clone(),
            None => {
                let pipeline = crate::scoped(&device, || {
                    Ok(fullscreen_pipeline(
                        &device,
                        Fullscreen {
                            label: "engine tonemap",
                            layout,
                            module,
                            fragment: "fs_main",
                            format: output.format,
                            blend: None,
                        },
                    ))
                })?;
                self.pipelines.insert(output.format, pipeline.clone());
                pipeline
            }
        };
        let entry = self
            .views
            .entry(ctx.view.id)
            .or_insert_with(|| (uniform(&device, "engine tonemap params", 16 * 5), 0));
        let frame = entry.1.wrapping_add(1) % 65_536;
        self.pending.insert(ctx.view.id);
        let v = &settings.vignette;
        let n = &settings.grain;
        let flag = |on: bool| if on { 1.0 } else { 0.0 };
        let params = [
            [
                output.viewport.x as f32,
                output.viewport.y as f32,
                output.viewport.width as f32,
                output.viewport.height as f32,
            ],
            [
                settings.tonemap.code(),
                flag(!output.format.is_srgb()),
                flag(v.enabled && v.intensity > 0.0),
                flag(n.enabled && n.intensity > 0.0),
            ],
            [v.intensity, v.smoothness, v.center[0], v.center[1]],
            [v.color[0], v.color[1], v.color[2], frame as f32],
            [n.intensity, n.response, flag(ctx.view.linear_output), 0.0],
        ];
        ctx.gpu.queue.write_buffer(&entry.0, 0, &f32_bytes(&params));
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("engine tonemap"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&hdr),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: entry.0.as_entire_binding(),
                },
            ],
        });
        let mut pass = ctx.output_pass("engine tonemap")?;
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}
