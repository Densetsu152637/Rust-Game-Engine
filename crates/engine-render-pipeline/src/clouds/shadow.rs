//! The shadow map of the clouds.
//!
//! One compute pass of the Prepare stage per view and frame. It marches the layer
//! along the sun's direction for every texel of a square grid across that
//! direction, centred near the camera, and hands the map to `engine::lighting`
//! (`engine_cloud_visibility`). Everything that asks for the visibility of the sun
//! gets the shadow: surfaces, particles and the froxel grid of `engine.fog`, whose
//! light shafts then follow the gaps between the clouds.

use super::model::{SUN_HORIZON, smoothstep};
use super::{
    CLOUD_SHADOWS_FEATURE, CloudControls, CloudFrame, CloudUniform, create_bind_group,
    create_layout, medium_source, uniform_binding, uniform_buffer,
};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{BoxResult, Context, Result};
use crate::feature::{FeatureDescriptor, PipelineFeature, Stage};
use crate::lighting::{CLOUD_SHADOW_EDGE, CloudShadowLookup};
use crate::targets::HDR_FORMAT;
use bytemuck::{Pod, Zeroable};
use glam::DVec3;

/// Samples of the layer along the sun's direction per texel of the shadow map.
pub const SHADOW_STEPS: u32 = 48;
/// Edge of a workgroup of `clouds_shadow.wgsl`, in texels.
const WORKGROUP_EDGE: u32 = 8;

const SHADOW_WGSL: &str = include_str!("../wgsl/clouds_shadow.wgsl");

/// The WGSL of the pass; it imports nothing.
fn pass_source() -> String {
    let medium = medium_source();
    format!("const CLOUD_SHADOW_STEPS: u32 = {SHADOW_STEPS}u;\n{medium}\n{SHADOW_WGSL}")
}

/// `CloudShadow` in `clouds_shadow.wgsl` (std140: four `vec4`s).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
struct ShadowUniform {
    right: [f32; 4],
    up: [f32; 4],
    centre: [f32; 4],
    sun: [f32; 4],
}

/// Where the shadow map of a frame lies.
#[derive(Clone, Copy, Debug)]
struct Placement {
    /// Unit axes of the grid and the direction toward the sun.
    right: DVec3,
    up: DVec3,
    sun: DVec3,
    /// Centre of the grid along `right` and `up`, relative to the camera, metres.
    centre: [f64; 2],
    /// Half the width of the grid, metres.
    extent: f64,
    /// Metres per unit of the stored depths.
    unit: f64,
    strength: f64,
}

impl Placement {
    /// The map of `frame` for light from `toward`; `None` without a shadow.
    ///
    /// The grid moves with the camera in whole texels of the absolute position, so
    /// that a moving camera or a floating-origin rebase does not make the shadows
    /// swim.
    fn new(frame: &CloudFrame, toward: [f32; 3]) -> Option<Self> {
        let settings = &frame.settings;
        let sun = DVec3::from(toward.map(f64::from)).try_normalize()?;
        // The path through the layer grows as the sun sinks, until the steps
        // cannot follow the clouds: fade the shadow out before that.
        let strength = f64::from(settings.shadow_strength) * smoothstep(0.0, SUN_HORIZON, sun.y);
        if strength <= 0.0 {
            return None;
        }
        let reference = if sun.y > 0.99 { DVec3::X } else { DVec3::Y };
        let right = reference.cross(sun).normalize();
        let up = sun.cross(right);
        let extent = f64::from(settings.shadow_distance);
        let texel = 2.0 * extent / f64::from(CLOUD_SHADOW_EDGE);
        let camera = DVec3::from(frame.camera_position);
        let centre = [right, up].map(|axis| {
            let at = camera.dot(axis);
            (at / texel).floor() * texel - at
        });
        Some(Self {
            right,
            up,
            sun,
            centre,
            extent,
            unit: (settings.thickness() / sun.y).max(1.0),
            strength,
        })
    }

    fn uniform(&self) -> ShadowUniform {
        let centre = self.right * self.centre[0] + self.up * self.centre[1];
        let pack = |v: DVec3, w: f64| v.extend(w).as_vec4().to_array();
        ShadowUniform {
            right: pack(self.right, self.extent),
            up: pack(self.up, self.unit),
            centre: pack(centre, 0.0),
            sun: pack(self.sun, 0.0),
        }
    }

    fn lookup(&self) -> CloudShadowLookup {
        let width = 2.0 * self.extent;
        let axis = |axis: DVec3, centre: f64| {
            (axis / width)
                .extend(0.5 - centre / width)
                .as_vec4()
                .to_array()
        };
        CloudShadowLookup {
            right: axis(self.right, self.centre[0]),
            up: axis(self.up, self.centre[1]),
            sun: (self.sun / self.unit)
                .extend(self.strength)
                .as_vec4()
                .to_array(),
        }
    }
}

struct Gpu {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

fn create_gpu(setup: &FeatureSetup<'_>) -> Result<Gpu> {
    let device = &setup.gpu.device;
    let label = CLOUD_SHADOWS_FEATURE;
    let source = setup
        .composer
        .compose(&pass_source())
        .context("composing engine.clouds.shadows")?;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layout = create_layout(
        device,
        label,
        wgpu::ShaderStages::COMPUTE,
        &[
            uniform_binding::<CloudUniform>(),
            uniform_binding::<ShadowUniform>(),
            wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: HDR_FORMAT,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
        ],
    );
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
    Ok(Gpu { layout, pipeline })
}

/// The shadow of the clouds on everything the sun lights.
pub struct CloudShadowFeature {
    controls: CloudControls,
    gpu: Option<Gpu>,
}

impl CloudShadowFeature {
    /// The feature reading its per-view settings from `controls`.
    pub fn new(controls: CloudControls) -> Self {
        Self {
            controls,
            gpu: None,
        }
    }
}

impl PipelineFeature for CloudShadowFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(CLOUD_SHADOWS_FEATURE, Stage::Prepare).disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        self.gpu = Some(create_gpu(setup)?);
        Ok(())
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let (Some(frame), Some(lighting)) = (self.controls.visible(ctx.view.id)?, ctx.shadows)
        else {
            return Ok(());
        };
        let (Some(map), Some(sun)) = (lighting.cloud_shadow_map(), lighting.sun) else {
            return Ok(());
        };
        let Some(placement) = Placement::new(&frame, sun) else {
            return Ok(());
        };
        let gpu = self.gpu.as_ref().context("cloud shadows not prepared")?;
        let label = CLOUD_SHADOWS_FEATURE;
        let clouds = uniform_buffer(ctx.gpu, label, &CloudUniform::new(&frame));
        let shadow = uniform_buffer(ctx.gpu, label, &placement.uniform());
        let bind = create_bind_group(
            &ctx.gpu.device,
            label,
            &gpu.layout,
            &[
                clouds.as_entire_binding(),
                shadow.as_entire_binding(),
                wgpu::BindingResource::TextureView(map),
            ],
        );
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(label),
                timestamp_writes: None,
            });
        pass.set_pipeline(&gpu.pipeline);
        // The view group without the map this pass writes.
        pass.set_bind_group(0, lighting.shadow_group(), &[]);
        pass.set_bind_group(1, &bind, &[]);
        let groups = CLOUD_SHADOW_EDGE.div_ceil(WORKGROUP_EDGE);
        pass.dispatch_workgroups(groups, groups, 1);
        drop(pass);
        lighting.enable_cloud_shadows(&ctx.gpu.queue, &placement.lookup());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clouds::{CloudSettings, sun_depth};

    fn frame(settings: CloudSettings, camera: [f64; 3]) -> CloudFrame {
        CloudFrame::new(settings, camera, 0.0).unwrap()
    }

    fn shadowed() -> CloudSettings {
        CloudSettings {
            shadow_strength: 0.8,
            shadow_distance: 2560.0,
            ..Default::default()
        }
    }

    #[test]
    fn the_shader_composes_and_its_uniforms_have_the_rust_size() {
        let source = crate::ShaderComposer::new()
            .compose(&pass_source())
            .unwrap();
        let module = crate::validate_wgsl(&source).unwrap();
        let entry = &module.entry_points[0];
        assert_eq!(entry.workgroup_size, [WORKGROUP_EDGE, WORKGROUP_EDGE, 1]);
        for (name, size) in [
            ("Clouds", std::mem::size_of::<CloudUniform>()),
            ("CloudShadow", std::mem::size_of::<ShadowUniform>()),
        ] {
            let span = module.types.iter().find_map(|(_, ty)| match ty.inner {
                naga::TypeInner::Struct { span, .. } if ty.name.as_deref() == Some(name) => {
                    Some(span)
                }
                _ => None,
            });
            assert_eq!(span, Some(size as u32), "{name}");
        }
    }

    #[test]
    fn the_map_is_centred_on_the_camera_and_moves_in_whole_texels() {
        let toward = [0.3f32, 0.8, -0.4];
        let texel = 2.0 * 2560.0 / f64::from(CLOUD_SHADOW_EDGE);
        for camera in [[0.0; 3], [3.0e6, 1200.0, -7.0e6]] {
            let here = Placement::new(&frame(shadowed(), camera), toward).unwrap();
            assert!(here.right.dot(here.up).abs() < 1e-12);
            assert!(here.right.dot(here.sun).abs() < 1e-12);
            assert!(here.right.is_normalized() && here.up.is_normalized());
            assert!(here.centre.iter().all(|c| (-texel..=0.0).contains(c)));
            // A step of the camera moves the grid by whole texels in the world.
            let step = DVec3::new(7.3, 0.4, 12.9);
            let moved = (DVec3::from(camera) + step).to_array();
            let there = Placement::new(&frame(shadowed(), moved), toward).unwrap();
            for (axis, k) in [(here.right, 0), (here.up, 1)] {
                let shift = (step.dot(axis) + there.centre[k] - here.centre[k]) / texel;
                assert!((shift - shift.round()).abs() < 1e-5, "{shift}");
            }
        }
    }

    #[test]
    fn the_lookup_inverts_the_placement() {
        let placement = Placement::new(&frame(shadowed(), [5.0, 2.0, 9.0]), [0.5, 0.5, 0.1]);
        let placement = placement.unwrap();
        let lookup = placement.lookup();
        let at = |row: [f32; 4], p: DVec3| {
            let row = row.map(f64::from);
            row[0] * p.x + row[1] * p.y + row[2] * p.z + row[3]
        };
        // The point of grid position (0.25, -0.5), 300 m toward the sun.
        let p = placement.right * (placement.centre[0] + 0.25 * placement.extent)
            + placement.up * (placement.centre[1] - 0.5 * placement.extent)
            + placement.sun * 300.0;
        assert!((at(lookup.right, p) - 0.625).abs() < 1e-5);
        assert!((at(lookup.up, p) - 0.25).abs() < 1e-5);
        let [x, y, z, strength] = lookup.sun;
        let depth = at([x, y, z, 0.0], p) * placement.unit;
        assert!((depth - 300.0).abs() < 1e-2, "{depth}");
        assert!((f64::from(strength) - 0.8).abs() < 1e-6);
    }

    #[test]
    fn a_low_sun_or_zero_strength_has_no_shadow() {
        let frame = |strength| {
            frame(
                CloudSettings {
                    shadow_strength: strength,
                    ..shadowed()
                },
                [0.0; 3],
            )
        };
        assert!(Placement::new(&frame(0.0), [0.0, 1.0, 0.0]).is_none());
        assert!(Placement::new(&frame(1.0), [1.0, 0.0, 0.0]).is_none());
        assert!(Placement::new(&frame(1.0), [1.0, -0.2, 0.0]).is_none());
        assert!(Placement::new(&frame(1.0), [0.0; 3]).is_none());
        let low = Placement::new(&frame(1.0), [1.0, 0.025, 0.0]).unwrap();
        assert!(low.strength > 0.0 && low.strength < 1.0);
        assert!(Placement::new(&frame(1.0), [0.0, 1.0, 0.0]).is_some());
    }

    #[test]
    fn the_reference_depth_covers_the_layer_above_the_point() {
        let settings = CloudSettings {
            base_altitude: 100.0,
            top_altitude: 300.0,
            density: 0.01,
            noise_amount: 0.0,
            ..shadowed()
        };
        let up = [0.0, 1.0, 0.0];
        for planet_radius in [0.0, 6.36e6] {
            let frame = frame(
                CloudSettings {
                    planet_radius,
                    ..settings
                },
                [0.0, 2.0, 0.0],
            );
            let depth = |offset| sun_depth(&frame, offset, up, 400);
            // The profile integrates to three quarters of the thickness.
            assert!((depth([0.0, -2.0, 0.0]) - 1.5).abs() < 1e-3);
            assert!((depth([50.0, 40.0, -30.0]) - 1.5).abs() < 1e-3);
            let inside = depth([0.0, 198.0, 0.0]);
            assert!(inside > 0.0 && inside < 1.5, "{inside}");
            assert_eq!(depth([0.0, 400.0, 0.0]), 0.0, "above the clouds");
        }
    }
}
