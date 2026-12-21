//! The depth of field, motion blur and spatial AA render features.

use crate::error::{FeatureResult, PostEffectsError, Result};
use crate::{DOF_FEATURE, MOTION_BLUR_FEATURE, PostEffects, SPATIAL_AA_FEATURE};
use bytemuck::{Pod, Zeroable};
use engine_render_pipeline::{
    FeatureContext, FeatureDescriptor, FeatureNeeds, FeatureSetup, PipelineFeature, Stage,
};

/// The view's inverse projection, after checking that it maps the near and
/// far clip planes to finite, increasing view-space distances.
fn inverse_projection(view: &engine_render_pipeline::ViewData) -> Result<[[f32; 4]; 4]> {
    let inverse = view.clip_from_view.inverse();
    if !inverse.is_finite() {
        return Err(PostEffectsError::InvalidProjection(
            "post effects require a finite inverse projection",
        ));
    }
    let mut previous = -1.0;
    for depth in [0.0, 1.0] {
        let point = inverse * glam::Vec4::new(0.0, 0.0, depth, 1.0);
        if !(point.w.is_finite() && point.w.abs() > 1e-6) {
            return Err(PostEffectsError::InvalidProjection(
                "post effects require a finite near and far clip plane",
            ));
        }
        let distance = (point.z / point.w).abs();
        if !(distance.is_finite() && distance > previous) {
            return Err(PostEffectsError::InvalidProjection(
                "post effects require increasing view-space depth",
            ));
        }
        previous = distance;
    }
    Ok(inverse.to_cols_array_2d())
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DofUniform {
    inverse_projection: [[f32; 4]; 4],
    geometry: [f32; 4], // output width/height, render width/height
    focus: [f32; 4],    // distance, range, radius, edge tolerance
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MotionUniform {
    inverse_projection: [[f32; 4]; 4],
    geometry: [f32; 4],
    blur: [f32; 4], // shutter, radius, edge tolerance, reset
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SpatialAaUniform {
    geometry: [f32; 4], // output width/height, threshold, strength
}

fn prepare_color_fullscreen(setup: &FeatureSetup<'_>) -> Fullscreen {
    let device = &setup.gpu.device;
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("spatial AA"),
        entries: &[texture_entry(0, false), uniform_entry(1)],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("spatial AA"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("spatial AA"),
        source: wgpu::ShaderSource::Wgsl(include_str!("spatial_aa.wgsl").into()),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("spatial AA"),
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
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: engine_render_pipeline::HDR_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    Fullscreen { layout, pipeline }
}

fn texture_entry(binding: u32, depth: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: if depth {
                wgpu::TextureSampleType::Depth
            } else {
                wgpu::TextureSampleType::Float { filterable: false }
            },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

struct Fullscreen {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

fn prepare_fullscreen(
    setup: &FeatureSetup<'_>,
    label: &str,
    shader: &str,
    motion: bool,
) -> Fullscreen {
    let device = &setup.gpu.device;
    let mut entries = vec![texture_entry(0, false), texture_entry(1, true)];
    if motion {
        entries.push(texture_entry(2, false));
    }
    entries.push(uniform_entry(if motion { 3 } else { 2 }));
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(shader.into()),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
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
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: engine_render_pipeline::HDR_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    Fullscreen { layout, pipeline }
}

fn make_uniform(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    bytes: &[u8],
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes.len() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, bytes);
    buffer
}

fn draw(
    ctx: &mut FeatureContext<'_>,
    name: &str,
    pipeline: &wgpu::RenderPipeline,
    bind: &wgpu::BindGroup,
    destination: &wgpu::TextureView,
) {
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(name),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: destination,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind, &[]);
    pass.draw(0..3, 0..1);
}

/// Output-size HDR gather against real scene depth.
pub struct DepthOfFieldFeature {
    controls: PostEffects,
    gpu: Option<Fullscreen>,
}

impl DepthOfFieldFeature {
    /// A feature reading its per-view settings from `controls`.
    #[must_use]
    pub fn new(controls: PostEffects) -> Self {
        Self {
            controls,
            gpu: None,
        }
    }
}

impl PipelineFeature for DepthOfFieldFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(DOF_FEATURE, Stage::PostProcess)
            .before(MOTION_BLUR_FEATURE)
            .disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> FeatureResult {
        self.gpu = Some(prepare_fullscreen(
            setup,
            "depth of field",
            include_str!("dof.wgsl"),
            false,
        ));
        Ok(())
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> FeatureResult {
        let Some(settings) = self.controls.dof(ctx.view.id)? else {
            return Ok(());
        };
        settings.validate()?;
        if settings.max_radius_pixels == 0.0 {
            return Ok(());
        }
        let gpu = self
            .gpu
            .as_ref()
            .ok_or(PostEffectsError::NotPrepared("depth of field"))?;
        let device = &ctx.gpu.device;
        let params = DofUniform {
            inverse_projection: inverse_projection(ctx.view)?,
            geometry: [
                ctx.view.output_size[0] as f32,
                ctx.view.output_size[1] as f32,
                ctx.view.render_size[0] as f32,
                ctx.view.render_size[1] as f32,
            ],
            focus: [
                settings.focus_distance,
                settings.focus_range,
                settings.max_radius_pixels,
                settings.edge_tolerance,
            ],
        };
        let uniform = make_uniform(
            device,
            &ctx.gpu.queue,
            "depth of field params",
            bytemuck::bytes_of(&params),
        );
        let depth = ctx.depth()?.view.clone();
        let (source, destination) = ctx.post_process_io()?;
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("depth of field"),
            layout: &gpu.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&depth),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        draw(ctx, "depth of field", &gpu.pipeline, &bind, &destination);
        Ok(())
    }
}

/// Output-size shutter gather against real render-size motion and depth.
pub struct MotionBlurFeature {
    controls: PostEffects,
    gpu: Option<Fullscreen>,
}

impl MotionBlurFeature {
    /// A feature reading its per-view settings from `controls`.
    #[must_use]
    pub fn new(controls: PostEffects) -> Self {
        Self {
            controls,
            gpu: None,
        }
    }
}

impl PipelineFeature for MotionBlurFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(MOTION_BLUR_FEATURE, Stage::PostProcess)
            .after(DOF_FEATURE)
            .needs(FeatureNeeds {
                motion: true,
                ..Default::default()
            })
            .disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> FeatureResult {
        self.gpu = Some(prepare_fullscreen(
            setup,
            "motion blur",
            include_str!("motion_blur.wgsl"),
            true,
        ));
        Ok(())
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> FeatureResult {
        let Some(settings) = self.controls.motion(ctx.view.id)? else {
            return Ok(());
        };
        settings.validate()?;
        if settings.shutter_scale == 0.0 || settings.max_radius_pixels == 0.0 {
            return Ok(());
        }
        let gpu = self
            .gpu
            .as_ref()
            .ok_or(PostEffectsError::NotPrepared("motion blur"))?;
        let device = &ctx.gpu.device;
        let params = MotionUniform {
            inverse_projection: inverse_projection(ctx.view)?,
            geometry: [
                ctx.view.output_size[0] as f32,
                ctx.view.output_size[1] as f32,
                ctx.view.render_size[0] as f32,
                ctx.view.render_size[1] as f32,
            ],
            blur: [
                settings.shutter_scale,
                settings.max_radius_pixels,
                settings.edge_tolerance,
                if ctx.view.reset_history { 1.0 } else { 0.0 },
            ],
        };
        let uniform = make_uniform(
            device,
            &ctx.gpu.queue,
            "motion blur params",
            bytemuck::bytes_of(&params),
        );
        let depth = ctx.depth()?.view.clone();
        let motion = ctx
            .motion()
            .ok_or(PostEffectsError::MissingMotionVectors("motion blur"))?
            .view
            .clone();
        let (source, destination) = ctx.post_process_io()?;
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("motion blur"),
            layout: &gpu.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&depth),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&motion),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        draw(ctx, "motion blur", &gpu.pipeline, &bind, &destination);
        Ok(())
    }
}

/// Bounded edge-directed spatial filtering of current HDR color only.
pub struct SpatialAaFeature {
    controls: PostEffects,
    gpu: Option<Fullscreen>,
}

impl SpatialAaFeature {
    /// A feature reading its per-view settings from `controls`.
    #[must_use]
    pub fn new(controls: PostEffects) -> Self {
        Self {
            controls,
            gpu: None,
        }
    }
}

impl PipelineFeature for SpatialAaFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(SPATIAL_AA_FEATURE, Stage::PostProcess)
            .after("engine.post")
            .after(MOTION_BLUR_FEATURE)
            .disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> FeatureResult {
        self.gpu = Some(prepare_color_fullscreen(setup));
        Ok(())
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> FeatureResult {
        let Some(settings) = self.controls.spatial_aa(ctx.view.id)? else {
            return Ok(());
        };
        settings.validate()?;
        if settings.strength == 0.0 {
            return Ok(());
        }
        let gpu = self
            .gpu
            .as_ref()
            .ok_or(PostEffectsError::NotPrepared("spatial AA"))?;
        let device = &ctx.gpu.device;
        let params = SpatialAaUniform {
            geometry: [
                ctx.view.output_size[0] as f32,
                ctx.view.output_size[1] as f32,
                settings.edge_threshold,
                settings.strength,
            ],
        };
        let uniform = make_uniform(
            device,
            &ctx.gpu.queue,
            "spatial AA params",
            bytemuck::bytes_of(&params),
        );
        let (source, destination) = ctx.post_process_io()?;
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spatial AA"),
            layout: &gpu.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        draw(ctx, "spatial AA", &gpu.pipeline, &bind, &destination);
        Ok(())
    }
}
