//! The uniform, shader sources and full-resolution pipeline of the cloud pass. Most wgpu
//! helpers are those of the atmosphere passes.

use super::detail::{CURL_SEED, EROSION_FREQUENCY, EROSION_SEED};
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

/// `EngineClouds` in `clouds_medium.wgsl` (std140: ten `vec4`s).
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
    pub(super) detail: [f32; 4],
    pub(super) weather: [f32; 4],
}

impl CloudUniform {
    /// The GPU uniform of `frame`.
    pub fn new(frame: &CloudFrame) -> Self {
        let s = &frame.settings;
        let [r, g, b] = s.albedo;
        let [ox, oy, oz] = frame.noise_origin().map(|v| v as f32);
        let shell = frame.shell();
        let weather = s.weather;
        let [map_x, map_z] = weather
            .map_or([0.0; 2], |weather| weather.cell_offset(s.noise_scale))
            .map(|v| v as f32);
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
            seed: [
                s.noise_seed,
                weather.map_or(0, |weather| weather.lattice_seed()),
                weather.map_or(0, |weather| weather.period()),
                0,
            ],
            planet: [
                shell.radius as f32,
                shell.planet as f32,
                s.base_altitude,
                sun_radius,
            ],
            detail: [s.curl, s.erosion, map_x, map_z],
            weather: weather.map_or([0.0; 4], |weather| {
                [
                    weather.coverage_variation,
                    weather.density_variation,
                    weather.height_variation,
                    1.0 / weather.cells as f32,
                ]
            }),
        }
    }
}

const MEDIUM_WGSL: &str = include_str!("../wgsl/clouds_medium.wgsl");
const MARCH_WGSL: &str = include_str!("../wgsl/clouds_march.wgsl");
const CLOUDS_WGSL: &str = include_str!("../wgsl/clouds.wgsl");

/// The uncomposed WGSL of the pass: view import, constants shared with the CPU
/// reference, scattering helpers, medium, march, atmosphere lookups, pass.
pub(super) fn pass_source() -> String {
    let clouds = march_source();
    let atmosphere = atmosphere::lookup_source();
    format!("#import engine::view\n{SCATTER_WGSL}\n{clouds}\n{atmosphere}\n{CLOUDS_WGSL}")
}

/// The medium and the march through it. They need [`SCATTER_WGSL`], `engine::view`, the
/// uniform `engine_clouds` and `engine_cloud_sunlight`.
pub(super) fn march_source() -> String {
    format!("{}\n{MARCH_WGSL}", medium_source())
}

/// `clouds_medium.wgsl` after the constants that the cloud passes share with the
/// CPU reference. It needs the uniform `engine_clouds`.
pub(super) fn medium_source() -> String {
    let mask = model::NOISE_PERIOD - 1;
    format!(
        "const ENGINE_CLOUD_NOISE_MASK: u32 = {mask}u;
const ENGINE_CLOUD_PROFILE_RISE: f32 = {:?};
const ENGINE_CLOUD_PROFILE_FALL: f32 = {:?};
const ENGINE_CLOUD_BACK_ANISOTROPY: f32 = {:?};
const ENGINE_CLOUD_BACK_WEIGHT: f32 = {:?};
const ENGINE_CLOUD_MS_OCTAVES: u32 = {}u;
const ENGINE_CLOUD_MS_FACTOR: f32 = {:?};
const ENGINE_CLOUD_AMBIENT_BASE: f32 = {:?};
const ENGINE_CLOUD_CUTOFF: f32 = {:?};
const ENGINE_CLOUD_FLAT_DIRECTION: f32 = {:?};
const ENGINE_CLOUD_SUN_HORIZON: f32 = {:?};
const ENGINE_CLOUD_CURL_SEED: u32 = {CURL_SEED}u;
const ENGINE_CLOUD_EROSION_SEED: u32 = {EROSION_SEED}u;
const ENGINE_CLOUD_EROSION_FREQUENCY: f32 = {EROSION_FREQUENCY:?};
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

/// Bindings 0 to 5 of every full-screen cloud pass (`clouds.wgsl`).
pub(super) fn pass_bindings() -> [wgpu::BindingType; 6] {
    [
        atmosphere::uniform_binding::<CloudUniform>(),
        atmosphere::texture_binding(false),
        atmosphere::depth_binding(),
        atmosphere::uniform_binding::<AtmosphereUniform>(),
        atmosphere::texture_binding(true),
        atmosphere::sampler_binding(),
    ]
}

/// What the full-screen cloud passes of one view and frame bind at 0 to 5.
pub(super) struct PassInputs<'a> {
    pub(super) clouds: wgpu::Buffer,
    pub(super) scene: wgpu::TextureView,
    pub(super) depth: wgpu::TextureView,
    pub(super) air: wgpu::Buffer,
    pub(super) transmittance: &'a wgpu::TextureView,
    pub(super) sampler: &'a wgpu::Sampler,
}

impl PassInputs<'_> {
    pub(super) fn resources(&self) -> [wgpu::BindingResource<'_>; 6] {
        [
            self.clouds.as_entire_binding(),
            wgpu::BindingResource::TextureView(&self.scene),
            wgpu::BindingResource::TextureView(&self.depth),
            self.air.as_entire_binding(),
            wgpu::BindingResource::TextureView(self.transmittance),
            wgpu::BindingResource::Sampler(self.sampler),
        ]
    }
}

/// Clear `targets` and draw the pipeline's fullscreen triangle into them.
pub(super) fn draw(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    pipeline: &wgpu::RenderPipeline,
    groups: [&wgpu::BindGroup; 2],
    targets: &[&wgpu::TextureView],
) {
    let attachments: Vec<_> = targets
        .iter()
        .map(|&view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })
        })
        .collect();
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &attachments,
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, groups[0], &[]);
    pass.set_bind_group(1, groups[1], &[]);
    pass.draw(0..3, 0..1);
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
        &pass_bindings(),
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
