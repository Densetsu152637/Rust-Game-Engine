//! The sky and aerial-perspective render features.

use super::gpu::{self, PassDescriptor};
use super::luts::AtmosphereLuts;
use super::model::SKY_VIEW_SIZE;
use super::{
    ATMOSPHERE_AERIAL_FEATURE, ATMOSPHERE_FEATURE, AtmosphereControls, AtmosphereFrame,
    AtmosphereSettings,
};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{BoxResult, Context, Result};
use crate::feature::{FeatureDescriptor, PipelineFeature, Stage};
use crate::targets::DEPTH_FORMAT;
use crate::view::ViewId;
use std::collections::HashMap;

/// The colour targets of `atmosphere_sky_view.wgsl`: diffuse, Mie, transmittance.
const SKY_VIEW_TARGETS: usize = 3;

/// Bindings 0 to 3 of every view pass: uniform, transmittance, sampler,
/// multiple scattering.
fn table_bindings() -> [wgpu::BindingType; 4] {
    [
        gpu::uniform_binding(),
        gpu::texture_binding(true),
        gpu::sampler_binding(),
        gpu::texture_binding(true),
    ]
}

/// The resources of [`table_bindings`].
fn table_resources<'a>(
    uniform: &'a wgpu::Buffer,
    luts: &'a AtmosphereLuts,
) -> [wgpu::BindingResource<'a>; 4] {
    [
        uniform.as_entire_binding(),
        wgpu::BindingResource::TextureView(&luts.transmittance),
        wgpu::BindingResource::Sampler(&luts.sampler),
        wgpu::BindingResource::TextureView(&luts.multi_scattering),
    ]
}

/// One view pass: its group 1 layout and pipeline.
struct ViewPass {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

/// Fixed-function state of a [`ViewPass`].
struct Outputs {
    targets: usize,
    blend: Option<wgpu::BlendState>,
    depth: Option<wgpu::DepthStencilState>,
}

impl ViewPass {
    /// Compose `source` and build its pipeline; `extra` are the bindings after
    /// [`table_bindings`].
    fn new(
        setup: &FeatureSetup<'_>,
        label: &str,
        source: &str,
        extra: &[wgpu::BindingType],
        outputs: Outputs,
    ) -> Result<Self> {
        let device = &setup.gpu.device;
        let source = setup
            .composer
            .compose(&gpu::pass_source(source))
            .with_context(|| format!("composing {label}"))?;
        let module = gpu::create_module(device, label, source);
        let layout = gpu::create_layout(device, label, &[&table_bindings()[..], extra].concat());
        let pipeline = gpu::create_pipeline(
            device,
            PassDescriptor {
                label,
                module: &module,
                entry: "fs_main",
                groups: &[Some(&setup.layouts.view), Some(&layout)],
                targets: outputs.targets,
                blend: outputs.blend,
                depth: outputs.depth,
            },
        );
        Ok(Self { layout, pipeline })
    }
}

struct SkyPipelines {
    sky_view: ViewPass,
    sky: ViewPass,
}

impl SkyPipelines {
    fn new(setup: &FeatureSetup<'_>) -> Result<Self> {
        let sky_view = ViewPass::new(
            setup,
            "engine.atmosphere sky view",
            gpu::SKY_VIEW_WGSL,
            &[],
            Outputs {
                targets: SKY_VIEW_TARGETS,
                blend: None,
                depth: None,
            },
        )?;
        let blend = |src_factor, dst_factor| wgpu::BlendComponent {
            src_factor,
            dst_factor,
            operation: wgpu::BlendOperation::Add,
        };
        let sky = ViewPass::new(
            setup,
            "engine.atmosphere",
            gpu::SKY_WGSL,
            &[gpu::texture_binding(true); SKY_VIEW_TARGETS],
            Outputs {
                targets: 1,
                // Add the radiance, keep the alpha.
                blend: Some(wgpu::BlendState {
                    color: blend(wgpu::BlendFactor::One, wgpu::BlendFactor::One),
                    alpha: blend(wgpu::BlendFactor::Zero, wgpu::BlendFactor::One),
                }),
                // The sky pass rasterizes at depth 1: only far-plane pixels pass.
                depth: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
            },
        )?;
        Ok(Self { sky_view, sky })
    }
}

/// Sky, planet and sun disk added where depth is at the far plane.
pub struct AtmosphereFeature {
    controls: AtmosphereControls,
    pipelines: Option<SkyPipelines>,
    /// The sky-view table of each view, rewritten every frame.
    sky_views: HashMap<ViewId, [wgpu::TextureView; SKY_VIEW_TARGETS]>,
}

impl AtmosphereFeature {
    /// The feature reading its per-view settings from `controls`.
    pub fn new(controls: AtmosphereControls) -> Self {
        Self {
            controls,
            pipelines: None,
            sky_views: HashMap::new(),
        }
    }
}

/// The frame and tables of the current view, or `None` when it has no
/// atmosphere or `active` rejects its settings.
fn active_frame(
    controls: &AtmosphereControls,
    ctx: &FeatureContext<'_>,
    active: impl Fn(&AtmosphereSettings) -> bool,
) -> Result<Option<(AtmosphereFrame, AtmosphereLuts)>> {
    let Some(frame) = controls.get(ctx.view.id)? else {
        return Ok(None);
    };
    if !active(&frame.settings) {
        return Ok(None);
    }
    let luts = controls.luts(ctx.gpu, ctx.view.id)?;
    Ok(luts.map(|luts| (frame, luts)))
}

impl PipelineFeature for AtmosphereFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(ATMOSPHERE_FEATURE, Stage::Sky).disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        self.controls.lock_luts()?.prepare(setup.gpu);
        self.sky_views.clear();
        self.pipelines = Some(SkyPipelines::new(setup)?);
        Ok(())
    }

    fn forget_view(&mut self, view: ViewId) {
        self.sky_views.remove(&view);
        let _ = self.controls.set(view, None);
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let active = active_frame(&self.controls, ctx, |s| s.intensity > 0.0)?;
        let Some((frame, luts)) = active else {
            self.sky_views.remove(&ctx.view.id);
            return Ok(());
        };
        let pipelines = self.pipelines.as_ref().context("atmosphere not prepared")?;
        let device = &ctx.gpu.device;
        let sky_view = self.sky_views.entry(ctx.view.id).or_insert_with(|| {
            std::array::from_fn(|_| {
                gpu::create_table(device, "engine.atmosphere sky view", SKY_VIEW_SIZE)
                    .create_view(&Default::default())
            })
        });
        let uniform = gpu::uniform_buffer(ctx.gpu, "engine.atmosphere", &frame);
        let tables = table_resources(&uniform, &luts);
        // From space the sky pass integrates its rays itself.
        if f64::from(frame.shader_altitude()) <= frame.settings.thickness() {
            let bind = gpu::create_bind_group(
                device,
                "engine.atmosphere sky view",
                &pipelines.sky_view.layout,
                &tables,
            );
            gpu::draw_fullscreen(
                ctx.encoder,
                "engine.atmosphere sky view",
                &pipelines.sky_view.pipeline,
                &[ctx.view_bind_group, &bind],
                &sky_view.each_ref(),
            );
        }
        let sky_view = sky_view.each_ref().map(wgpu::BindingResource::TextureView);
        let bind = gpu::create_bind_group(
            device,
            "engine.atmosphere",
            &pipelines.sky.layout,
            &[&tables[..], &sky_view[..]].concat(),
        );
        let mut pass = ctx.scene_pass("engine.atmosphere sky")?;
        pass.set_pipeline(&pipelines.sky.pipeline);
        pass.set_bind_group(0, ctx.view_bind_group, &[]);
        pass.set_bind_group(1, &bind, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

/// Atmospheric transmittance and in-scatter on opaque geometry.
pub struct AerialPerspectiveFeature {
    controls: AtmosphereControls,
    pass: Option<ViewPass>,
}

impl AerialPerspectiveFeature {
    /// The feature reading its per-view settings from `controls`.
    pub fn new(controls: AtmosphereControls) -> Self {
        Self {
            controls,
            pass: None,
        }
    }
}

impl PipelineFeature for AerialPerspectiveFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(ATMOSPHERE_AERIAL_FEATURE, Stage::OpaqueEffects)
            // Fog the reflected image consistently with the surfaces it shows:
            // decals, then SSR, then aerial perspective.
            .after(crate::pipeline::names::SSR)
            .disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        self.controls.lock_luts()?.prepare(setup.gpu);
        self.pass = Some(ViewPass::new(
            setup,
            "engine.atmosphere.aerial",
            gpu::AERIAL_WGSL,
            &[gpu::texture_binding(false), gpu::depth_binding()],
            Outputs {
                targets: 1,
                blend: None,
                depth: None,
            },
        )?);
        Ok(())
    }

    fn forget_view(&mut self, view: ViewId) {
        let _ = self.controls.set(view, None);
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let active = active_frame(&self.controls, ctx, |s| {
            s.aerial_perspective_scale > 0.0 && s.intensity > 0.0
        })?;
        let Some((frame, luts)) = active else {
            return Ok(());
        };
        let pass = self
            .pass
            .as_ref()
            .context("aerial perspective not prepared")?;
        let uniform = gpu::uniform_buffer(ctx.gpu, "engine.atmosphere.aerial", &frame);
        let depth = ctx.depth()?.view.clone();
        let (source, destination) = ctx.opaque_effect_io()?;
        let scene = [
            wgpu::BindingResource::TextureView(&source),
            wgpu::BindingResource::TextureView(&depth),
        ];
        let bind = gpu::create_bind_group(
            &ctx.gpu.device,
            "engine.atmosphere.aerial",
            &pass.layout,
            &[&table_resources(&uniform, &luts)[..], &scene[..]].concat(),
        );
        gpu::draw_fullscreen(
            ctx.encoder,
            "engine.atmosphere.aerial",
            &pass.pipeline,
            &[ctx.view_bind_group, &bind],
            &[&destination],
        );
        Ok(())
    }
}
