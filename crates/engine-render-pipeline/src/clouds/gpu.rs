//! The uniform, shader sources and pipeline of the cloud pass. The wgpu helpers are
//! those of the atmosphere passes.

use super::model::{
    self, AMBIENT_BASE, BACK_ANISOTROPY, BACK_WEIGHT, CUTOFF_TRANSMITTANCE, FLAT_DIRECTION,
    MS_FACTOR, MS_OCTAVES, PROFILE_FALL, PROFILE_RISE, SUN_HORIZON,
};
use super::{CLOUDS_FEATURE, CloudFrame, SUN_RADIUS};
use crate::atmosphere::gpu::{self as atmosphere, AtmosphereUniform, PassDescriptor};
use crate::context::FeatureSetup;
use crate::error::{Context, Result};
use crate::shader::SCATTER_WGSL;
use crate::targets::HDR_FORMAT;
use bytemuck::{Pod, Zeroable};

/// `Clouds` in `clouds_medium.wgsl` (std140: eight `vec4`s).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CloudUniform {
    pub(super) albedo: [f32; 4],
    pub(super) layer: [f32; 4],
    pub(super) density: [f32; 4],
    pub(super) steps: [f32; 4],
    pub(super) origin: [f32; 4],
    pub(super) lighting: [f32; 4],
    pub(super) seed: [u32; 4],
    pub(super) planet: [f32; 4],
}

impl CloudUniform {
    /// The GPU uniform of `frame`.
    pub fn new(frame: &CloudFrame) -> Self {
        let s = &frame.settings;
        let [r, g, b] = s.albedo;
        let [ox, oy, oz] = frame.noise_origin().map(|v| v as f32);
        let shell = frame.shell();
        let sun_radius = frame
            .atmosphere
            .map_or(SUN_RADIUS as f32, |a| 0.5 * a.settings.sun_angular_diameter);
        Self {
            albedo: [r, g, b, s.anisotropy],
            layer: [
                s.thickness() as f32,
                frame.camera_height() as f32,
                s.max_distance,
                s.fade_distance,
            ],
            density: [s.density, s.coverage, s.noise_amount, 1.0 / s.noise_scale],
            steps: [
                s.noise_octaves as f32,
                s.primary_steps as f32,
                s.light_steps as f32,
                s.light_distance,
            ],
            origin: [ox, oy, oz, if s.multiple_scattering { 1.0 } else { 0.0 }],
            lighting: [
                s.sun_intensity,
                s.ambient_intensity,
                if frame.atmosphere.is_some() { 1.0 } else { 0.0 },
                0.0,
            ],
            seed: [s.noise_seed, 0, 0, 0],
            planet: [
                shell.radius as f32,
                shell.planet as f32,
                s.base_altitude,
                sun_radius,
            ],
        }
    }
}

const MEDIUM_WGSL: &str = include_str!("../wgsl/clouds_medium.wgsl");
const CLOUDS_WGSL: &str = include_str!("../wgsl/clouds.wgsl");

/// The uncomposed WGSL of the pass: view import, constants shared with the CPU
/// reference, scattering helpers, medium, atmosphere lookups, pass.
pub(super) fn pass_source() -> String {
    let medium = medium_source();
    let atmosphere = atmosphere::lookup_source();
    format!("#import engine::view\n{SCATTER_WGSL}\n{medium}\n{atmosphere}\n{CLOUDS_WGSL}")
}

/// `clouds_medium.wgsl` after the constants that the cloud passes share with the
/// CPU reference.
pub(super) fn medium_source() -> String {
    let mask = model::NOISE_PERIOD - 1;
    format!(
        "const CLOUD_NOISE_MASK: u32 = {mask}u;
const CLOUD_PROFILE_RISE: f32 = {:?};
const CLOUD_PROFILE_FALL: f32 = {:?};
const CLOUD_BACK_ANISOTROPY: f32 = {:?};
const CLOUD_BACK_WEIGHT: f32 = {:?};
const CLOUD_MS_OCTAVES: u32 = {}u;
const CLOUD_MS_FACTOR: f32 = {:?};
const CLOUD_AMBIENT_BASE: f32 = {:?};
const CLOUD_CUTOFF: f32 = {:?};
const CLOUD_FLAT_DIRECTION: f32 = {:?};
const CLOUD_SUN_HORIZON: f32 = {:?};
{MEDIUM_WGSL}",
        PROFILE_RISE,
        PROFILE_FALL,
        BACK_ANISOTROPY,
        BACK_WEIGHT,
        MS_OCTAVES,
        MS_FACTOR,
        AMBIENT_BASE,
        CUTOFF_TRANSMITTANCE,
        FLAT_DIRECTION,
        SUN_HORIZON,
    )
}

/// The pass of [`super::CloudFeature`].
pub(super) struct Gpu {
    pub(super) layout: wgpu::BindGroupLayout,
    pub(super) pipeline: wgpu::RenderPipeline,
    /// Bound instead of an atmosphere's transmittance table and its sampler by a
    /// view without one, which never reads them.
    pub(super) no_transmittance: wgpu::TextureView,
    pub(super) no_sampler: wgpu::Sampler,
}

/// The placeholders of [`Gpu`].
fn no_atmosphere(device: &wgpu::Device) -> (wgpu::TextureView, wgpu::Sampler) {
    let label = Some("engine.clouds without an atmosphere");
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label,
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label,
        ..Default::default()
    });
    (texture.create_view(&Default::default()), sampler)
}

pub(super) fn create_gpu(setup: &FeatureSetup<'_>) -> Result<Gpu> {
    let device = &setup.gpu.device;
    let label = CLOUDS_FEATURE;
    let source = setup
        .composer
        .compose(&pass_source())
        .context("composing engine.clouds")?;
    let module = atmosphere::create_module(device, label, source);
    let layout = atmosphere::create_layout(
        device,
        label,
        wgpu::ShaderStages::FRAGMENT,
        &[
            atmosphere::uniform_binding::<CloudUniform>(),
            atmosphere::texture_binding(false),
            atmosphere::depth_binding(),
            atmosphere::uniform_binding::<AtmosphereUniform>(),
            atmosphere::texture_binding(true),
            atmosphere::sampler_binding(),
        ],
    );
    let pipeline = atmosphere::create_pipeline(
        device,
        PassDescriptor {
            label,
            module: &module,
            entry: "fs_main",
            groups: &[Some(&setup.layouts.view), Some(&layout)],
            targets: 1,
            blend: None,
            depth: None,
        },
    );
    let (no_transmittance, no_sampler) = no_atmosphere(device);
    Ok(Gpu {
        layout,
        pipeline,
        no_transmittance,
        no_sampler,
    })
}
