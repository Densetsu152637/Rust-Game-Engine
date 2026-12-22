//! The render features that hand the atmosphere to lit and blended surfaces.
//!
//! Both are compute passes of the Prepare stage. They fill the view's sky volume
//! ([`crate::lighting::SKY_VOLUME_SIZE`]), which `engine::lighting` samples in the
//! Opaque and Transparent stages: [`SkyLightingFeature`] its octahedral maps of
//! the sky, [`AerialVolumeFeature`] the light and transmittance between the
//! camera and a distance.

use super::gpu::{self, AtmosphereUniform};
use super::luts::AtmosphereLuts;
use super::passes::{active_frame, table_bindings, table_resources};
use super::{
    ATMOSPHERE_AERIAL_VOLUME_FEATURE, ATMOSPHERE_LIGHTING_FEATURE, AtmosphereControls,
    AtmosphereFrame,
};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{BoxResult, Context, Result};
use crate::feature::{FeatureDescriptor, PipelineFeature, Stage};
use crate::lighting::{SKY_EDGE, SKY_MAP_SLICES};
use crate::shadows::projection_depth_range;
use crate::targets::HDR_FORMAT;
use crate::view::ViewData;
use glam::Vec4;

/// Edge of a workgroup of the compute passes, in texels.
const WORKGROUP_EDGE: u32 = 8;
/// Farthest scaled distance an aerial volume covers, in metres: about the way
/// from the surface to the top of the default atmosphere at the horizon.
const MAX_VOLUME_REACH: f32 = 1.0e6;

/// One compute pass: its group 1 layout and pipeline.
struct ComputePass {
    label: &'static str,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

impl ComputePass {
    /// Compose `source` and build its pipeline over the bindings `types`.
    fn new(
        setup: &FeatureSetup<'_>,
        label: &'static str,
        source: &str,
        types: &[wgpu::BindingType],
    ) -> Result<Self> {
        let device = &setup.gpu.device;
        let source = setup
            .composer
            .compose(source)
            .with_context(|| format!("composing {label}"))?;
        let module = gpu::create_module(device, label, source);
        let layout = gpu::create_layout(device, label, wgpu::ShaderStages::COMPUTE, types);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&setup.layouts.view), Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(label),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        });
        Ok(Self {
            label,
            layout,
            pipeline,
        })
    }

    /// Dispatch over `depth` slices of the sky volume. `view` is an
    /// `engine::view` group without that volume, which the pass may write.
    fn encode(
        &self,
        ctx: &mut FeatureContext<'_>,
        view: &wgpu::BindGroup,
        resources: &[wgpu::BindingResource<'_>],
        depth: u32,
    ) {
        let bind = gpu::create_bind_group(&ctx.gpu.device, self.label, &self.layout, resources);
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(self.label),
                timestamp_writes: None,
            });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, view, &[]);
        pass.set_bind_group(1, &bind, &[]);
        let groups = SKY_EDGE.div_ceil(WORKGROUP_EDGE);
        pass.dispatch_workgroups(groups, groups, depth);
    }
}

/// The bindings of a pass that integrates the atmosphere into `output`.
fn march_bindings(output: wgpu::TextureViewDimension) -> [wgpu::BindingType; 5] {
    let [uniform, transmittance, sampler, multi_scattering] = table_bindings();
    [
        uniform,
        transmittance,
        sampler,
        multi_scattering,
        gpu::storage_binding(output),
    ]
}

/// The resources of [`march_bindings`].
fn march_resources<'a>(
    uniform: &'a wgpu::Buffer,
    luts: &'a AtmosphereLuts,
    output: &'a wgpu::TextureView,
) -> [wgpu::BindingResource<'a>; 5] {
    let [uniform, transmittance, sampler, multi_scattering] = table_resources(uniform, luts);
    [
        uniform,
        transmittance,
        sampler,
        multi_scattering,
        wgpu::BindingResource::TextureView(output),
    ]
}

/// The passes of [`SkyLightingFeature`] and the map between them.
struct SkyPasses {
    environment: ComputePass,
    prefilter: ComputePass,
    /// Unfiltered sky radiance; every view rewrites it before reading it.
    radiance: wgpu::TextureView,
}

impl SkyPasses {
    fn new(setup: &FeatureSetup<'_>) -> Result<Self> {
        let radiance = setup.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("engine.atmosphere.lighting radiance"),
            size: wgpu::Extent3d {
                width: SKY_EDGE,
                height: SKY_EDGE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        Ok(Self {
            environment: ComputePass::new(
                setup,
                "engine.atmosphere.lighting environment",
                &gpu::pass_source(gpu::ENVIRONMENT_WGSL),
                &march_bindings(wgpu::TextureViewDimension::D2),
            )?,
            prefilter: ComputePass::new(
                setup,
                "engine.atmosphere.lighting prefilter",
                gpu::PREFILTER_WGSL,
                &[
                    gpu::texture_binding(true),
                    gpu::sampler_binding(),
                    gpu::storage_binding(wgpu::TextureViewDimension::D3),
                ],
            )?,
            radiance: radiance.create_view(&Default::default()),
        })
    }
}

/// The sky as ambient light, image-based lighting and reflections of surfaces.
pub struct SkyLightingFeature {
    controls: AtmosphereControls,
    passes: Option<SkyPasses>,
}

impl SkyLightingFeature {
    /// The feature reading its per-view settings from `controls`.
    pub fn new(controls: AtmosphereControls) -> Self {
        Self {
            controls,
            passes: None,
        }
    }
}

impl PipelineFeature for SkyLightingFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(ATMOSPHERE_LIGHTING_FEATURE, Stage::Prepare).disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        self.controls.lock_luts()?.prepare(setup.gpu);
        self.passes = Some(SkyPasses::new(setup)?);
        Ok(())
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let active = active_frame(&self.controls, ctx, |s| s.intensity > 0.0)?;
        let (Some((frame, luts)), Some(lighting)) = (active, ctx.shadows) else {
            return Ok(());
        };
        let Some(volume) = lighting.sky_volume() else {
            return Ok(());
        };
        let passes = self.passes.as_ref().context("sky lighting not prepared")?;
        let uniform = gpu::uniform_buffer(
            ctx.gpu,
            ATMOSPHERE_LIGHTING_FEATURE,
            &AtmosphereUniform::new(&frame),
        );
        let view = lighting.shadow_group();
        passes.environment.encode(
            ctx,
            view,
            &march_resources(&uniform, &luts, &passes.radiance),
            1,
        );
        passes.prefilter.encode(
            ctx,
            view,
            &[
                wgpu::BindingResource::TextureView(&passes.radiance),
                wgpu::BindingResource::Sampler(&luts.sampler),
                wgpu::BindingResource::TextureView(volume),
            ],
            SKY_MAP_SLICES,
        );
        lighting.enable_sky(&ctx.gpu.queue);
        Ok(())
    }
}

/// Aerial perspective of surfaces that are not in the depth buffer.
pub struct AerialVolumeFeature {
    controls: AtmosphereControls,
    pass: Option<ComputePass>,
}

impl AerialVolumeFeature {
    /// The feature reading its per-view settings from `controls`.
    pub fn new(controls: AtmosphereControls) -> Self {
        Self {
            controls,
            pass: None,
        }
    }
}

/// Farthest distance of the frustum of `view` from its camera, times the aerial
/// distance scale of `frame`; within `1..=MAX_VOLUME_REACH` metres.
fn volume_reach(view: &ViewData, frame: &AtmosphereFrame) -> f32 {
    let (_, far) = projection_depth_range(view.clip_from_view);
    let view_from_clip = view.clip_from_view.inverse();
    // Distance along a corner ray per metre of view depth.
    let corner = |x: f32, y: f32| {
        let p = view_from_clip * Vec4::new(x, y, 0.0, 1.0);
        p.truncate().length() / p.z.abs()
    };
    let orthographic = view.clip_from_view.w_axis.w > 0.5;
    let stretch = if orthographic {
        1.0
    } else {
        [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
            .into_iter()
            .map(|(x, y)| corner(x, y))
            .fold(1.0, f32::max)
    };
    let reach = far * stretch * frame.settings.aerial_perspective_scale;
    // An infinite projection has no far plane.
    if reach.is_finite() && far > 0.0 {
        reach.clamp(1.0, MAX_VOLUME_REACH)
    } else {
        MAX_VOLUME_REACH
    }
}

impl PipelineFeature for AerialVolumeFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(ATMOSPHERE_AERIAL_VOLUME_FEATURE, Stage::Prepare)
            .disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        self.controls.lock_luts()?.prepare(setup.gpu);
        self.pass = Some(ComputePass::new(
            setup,
            ATMOSPHERE_AERIAL_VOLUME_FEATURE,
            &gpu::pass_source(gpu::VOLUME_WGSL),
            &march_bindings(wgpu::TextureViewDimension::D3),
        )?);
        Ok(())
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let active = active_frame(&self.controls, ctx, |s| {
            s.aerial_perspective_scale > 0.0 && s.intensity > 0.0
        })?;
        let (Some((frame, luts)), Some(lighting)) = (active, ctx.shadows) else {
            return Ok(());
        };
        let Some(volume) = lighting.sky_volume() else {
            return Ok(());
        };
        let pass = self.pass.as_ref().context("aerial volume not prepared")?;
        let reach = volume_reach(ctx.view, &frame);
        let uniform = gpu::uniform_buffer(
            ctx.gpu,
            ATMOSPHERE_AERIAL_VOLUME_FEATURE,
            &AtmosphereUniform::new(&frame).with_volume(reach),
        );
        pass.encode(
            ctx,
            lighting.shadow_group(),
            &march_resources(&uniform, &luts, volume),
            1,
        );
        lighting.enable_aerial(
            &ctx.gpu.queue,
            [frame.settings.aerial_perspective_scale, reach],
            [frame.settings.planet_radius, frame.shader_altitude()],
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atmosphere::AtmosphereSettings;
    use crate::lighting::{SKY_AERIAL_SLICES, SKY_ROUGHNESS_SLICES, SKY_VOLUME_SIZE};
    use crate::shader::{LIGHTING_WGSL, ShaderComposer, validate_wgsl};
    use crate::view::ViewId;
    use glam::Mat4;
    use glam::camera::rh::proj::directx::{orthographic, perspective};

    fn reach(projection: Mat4, scale: f32) -> f32 {
        let view = ViewData::new(ViewId(1), Mat4::IDENTITY, projection, [8, 8], [8, 8]).unwrap();
        let settings = AtmosphereSettings {
            aerial_perspective_scale: scale,
            ..Default::default()
        };
        volume_reach(&view, &AtmosphereFrame::new(settings, 0.0).unwrap())
    }

    #[test]
    fn the_volume_reaches_the_far_corners_and_stays_in_range() {
        // tan(45 degrees) = 1 to the side and up: the corner ray is sqrt(3) long.
        let square = perspective(std::f32::consts::FRAC_PI_2, 1.0, 0.1, 1000.0);
        let corner = 1000.0 * 3.0f32.sqrt();
        assert!((reach(square, 1.0) - corner).abs() < 0.01 * corner);
        assert!((reach(square, 2.0) - 2.0 * corner).abs() < 0.02 * corner);
        let flat = orthographic(-5.0, 5.0, -5.0, 5.0, 0.1, 100.0);
        assert!((reach(flat, 1.0) - 100.0).abs() < 0.1);
        assert_eq!(reach(square, 1.0e-6), 1.0);
        assert_eq!(reach(square, 1000.0), MAX_VOLUME_REACH);
        // The limit of `perspective` for a far plane at infinity.
        let mut endless = square;
        endless.z_axis.z = -1.0;
        endless.w_axis.z = -0.1;
        assert_eq!(reach(endless, 1.0), MAX_VOLUME_REACH);
    }

    #[test]
    fn the_shader_volume_has_the_rust_layout() {
        let source = LIGHTING_WGSL.replace("\r\n", "\n");
        for (name, value) in [
            ("ENGINE_SKY_EDGE", SKY_EDGE),
            // The octahedral maps use an odd number of texels.
            ("ENGINE_SKY_MAP_EDGE", SKY_EDGE - 1),
            ("ENGINE_SKY_AERIAL_SLICES", SKY_AERIAL_SLICES),
            ("ENGINE_SKY_ROUGHNESS_SLICES", SKY_ROUGHNESS_SLICES),
            ("ENGINE_SKY_SLICES", SKY_VOLUME_SIZE[2]),
        ] {
            let line = format!("const {name}: f32 = {value}.0;\n");
            assert!(source.contains(&line), "{line}");
        }
        assert_eq!(SKY_MAP_SLICES, SKY_ROUGHNESS_SLICES + 1);
        assert_eq!(SKY_VOLUME_SIZE[2], 2 * SKY_AERIAL_SLICES + SKY_MAP_SLICES);
    }

    #[test]
    fn compute_shaders_compose_and_number_their_bindings_in_order() {
        let composer = ShaderComposer::new();
        for (source, count) in [
            (gpu::pass_source(gpu::VOLUME_WGSL), 5),
            (gpu::pass_source(gpu::ENVIRONMENT_WGSL), 5),
            (gpu::PREFILTER_WGSL.to_owned(), 3),
        ] {
            let module = validate_wgsl(&composer.compose(&source).unwrap()).unwrap();
            let mut own: Vec<u32> = module
                .global_variables
                .iter()
                .filter_map(|(_, variable)| variable.binding.as_ref())
                .filter(|binding| binding.group == 1)
                .map(|binding| binding.binding)
                .collect();
            own.sort_unstable();
            assert_eq!(own, (0..count).collect::<Vec<_>>());
            let entry = &module.entry_points[0];
            assert_eq!(entry.name, "cs_main");
            assert_eq!(entry.workgroup_size, [WORKGROUP_EDGE, WORKGROUP_EDGE, 1]);
        }
    }
}
