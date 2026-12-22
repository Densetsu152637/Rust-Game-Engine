//! The uniform, shader sources and wgpu helpers of the atmosphere passes.
//!
//! Every pass numbers its bindings from 0 in the order of the slices passed to
//! [`create_layout`] and [`create_bind_group`]; the WGSL files list the same
//! order.

use super::AtmosphereFrame;
use super::model::{self, MAX_SUNS};
use crate::shader::SCATTER_WGSL;
use crate::targets::HDR_FORMAT;
use bytemuck::{Pod, Zeroable};
use engine_render_wgpu::GpuContext;

/// `Atmosphere` in `atmosphere.wgsl` (std140: six `vec4`s and one per sun).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct AtmosphereUniform {
    pub(super) rayleigh: [f32; 4],
    pub(super) mie: [f32; 4],
    pub(super) ozone: [f32; 4],
    pub(super) layer: [f32; 4],
    pub(super) ground: [f32; 4],
    pub(super) geometry: [f32; 4],
    pub(super) suns: [[f32; 4]; MAX_SUNS],
}

impl AtmosphereUniform {
    /// The GPU uniform of `frame`, for the first sun and without an aerial
    /// volume.
    pub fn new(frame: &AtmosphereFrame) -> Self {
        let s = &frame.settings;
        let [or, og, ob] = s.ozone_absorption;
        let [ar, ag, ab] = s.ground_albedo;
        let [rr, rg, rb] = s.rayleigh_scattering;
        Self {
            rayleigh: [rr, rg, rb, s.rayleigh_scale_height],
            mie: [
                s.mie_scattering,
                s.mie_absorption,
                s.mie_scale_height,
                s.mie_anisotropy,
            ],
            ozone: [or, og, ob, 0.0],
            layer: [
                s.ozone_center_height,
                s.ozone_width,
                s.aerial_perspective_scale,
                0.5 * s.sun_angular_diameter,
            ],
            ground: [ar, ag, ab, s.intensity],
            geometry: [
                s.planet_radius,
                s.thickness() as f32,
                frame.shader_altitude(),
                0.0,
            ],
            suns: frame.sun_irradiance.map_or([[0.0; 4]; MAX_SUNS], |suns| {
                suns.map(|[r, g, b]| [r, g, b, 1.0])
            }),
        }
    }

    /// For the sky-view table of sun `index` (below [`MAX_SUNS`]).
    pub(super) fn for_sun(mut self, index: usize) -> Self {
        self.geometry[3] = index as f32;
        self
    }

    /// For an aerial volume covering `reach` scaled metres.
    pub(super) fn with_volume(mut self, reach: f32) -> Self {
        self.ozone[3] = reach;
        self
    }
}

const COMMON_WGSL: &str = include_str!("../wgsl/atmosphere.wgsl");
const MARCH_WGSL: &str = include_str!("../wgsl/atmosphere_march.wgsl");
const LUT_WGSL: &str = include_str!("../wgsl/atmosphere_lut.wgsl");
pub(super) const SKY_VIEW_WGSL: &str = include_str!("../wgsl/atmosphere_sky_view.wgsl");
pub(super) const SKY_WGSL: &str = include_str!("../wgsl/atmosphere_sky.wgsl");
pub(super) const AERIAL_WGSL: &str = include_str!("../wgsl/atmosphere_aerial.wgsl");
pub(super) const VOLUME_WGSL: &str = include_str!("../wgsl/atmosphere_volume.wgsl");
pub(super) const ENVIRONMENT_WGSL: &str = include_str!("../wgsl/atmosphere_environment.wgsl");
/// Self-contained: composed without [`pass_source`].
pub(super) const PREFILTER_WGSL: &str = include_str!("../wgsl/atmosphere_prefilter.wgsl");

/// The WGSL constants whose single source is `model.rs`.
fn constants() -> String {
    let size = |[width, height]: [u32; 2]| format!("vec2<f32>({width}.0, {height}.0)");
    format!(
        "const ATM_MAX_SUNS: u32 = {MAX_SUNS}u;
const SKY_STEPS: u32 = {}u;
const AERIAL_STEPS: u32 = {}u;
const SUN_STEPS: u32 = {}u;
const MULTI_STEPS: u32 = {}u;
const MULTI_DIRECTIONS: u32 = {}u;
const ATM_TRANSMITTANCE_SIZE: vec2<f32> = {};
const ATM_MULTI_SCATTERING_SIZE: vec2<f32> = {};
const ATM_SKY_VIEW_SIZE: vec2<f32> = {};
const ATM_MAX_SCATTER_RATIO: f32 = {:?};
const ATM_MIN_SUN_RADIUS: f32 = {:?};
const ATM_DISK_NORMALISATION: f32 = {:?};
",
        model::SKY_STEPS,
        model::AERIAL_STEPS,
        model::SUN_STEPS,
        model::MULTI_STEPS,
        model::MULTI_DIRECTIONS,
        size(model::TRANSMITTANCE_SIZE),
        size(model::MULTI_SCATTERING_SIZE),
        size(model::SKY_VIEW_SIZE),
        model::MAX_SCATTER_RATIO,
        model::MIN_SUN_RADIUS,
        model::SUN_DISK_NORMALISATION,
    )
}

/// The medium, its geometry and the transmittance lookups, for passes outside this
/// module. They declare `atmosphere` ([`AtmosphereUniform`]), `transmittance_lut` and
/// `lut_sampler`.
pub(crate) fn lookup_source() -> String {
    format!("{}{COMMON_WGSL}", constants())
}

/// The WGSL of the two table passes; it imports nothing.
pub(super) fn lut_source() -> String {
    format!("{}{COMMON_WGSL}\n{LUT_WGSL}", constants())
}

/// The uncomposed WGSL of a view pass: view import, constants, shared model,
/// pass.
pub(super) fn pass_source(pass: &str) -> String {
    format!(
        "#import engine::view\n{}{SCATTER_WGSL}\n{COMMON_WGSL}\n{MARCH_WGSL}\n{pass}",
        constants()
    )
}

/// The [`AtmosphereUniform`] binding.
pub(super) fn uniform_binding() -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<AtmosphereUniform>() as u64),
    }
}

/// A 2D colour texture; `filterable` for the tables, read through a sampler.
pub(super) fn texture_binding(filterable: bool) -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable },
        view_dimension: wgpu::TextureViewDimension::D2,
        multisampled: false,
    }
}

/// A 2D array of colour textures, read through a sampler.
pub(super) fn array_binding() -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable: true },
        view_dimension: wgpu::TextureViewDimension::D2Array,
        multisampled: false,
    }
}

/// A write-only `Rgba16Float` storage texture.
pub(super) fn storage_binding(view_dimension: wgpu::TextureViewDimension) -> wgpu::BindingType {
    wgpu::BindingType::StorageTexture {
        access: wgpu::StorageTextureAccess::WriteOnly,
        format: HDR_FORMAT,
        view_dimension,
    }
}

/// A 2D depth texture.
pub(super) fn depth_binding() -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Depth,
        view_dimension: wgpu::TextureViewDimension::D2,
        multisampled: false,
    }
}

/// The linear sampler of the tables.
pub(super) fn sampler_binding() -> wgpu::BindingType {
    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)
}

/// A layout binding `types` at 0, 1, 2, ... for the shader stage `visibility`.
pub(super) fn create_layout(
    device: &wgpu::Device,
    label: &str,
    visibility: wgpu::ShaderStages,
    types: &[wgpu::BindingType],
) -> wgpu::BindGroupLayout {
    let entries: Vec<_> = (0u32..)
        .zip(types)
        .map(|(binding, ty)| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: *ty,
            count: None,
        })
        .collect();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    })
}

/// A bind group of `resources` at 0, 1, 2, ...
pub(super) fn create_bind_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    resources: &[wgpu::BindingResource<'_>],
) -> wgpu::BindGroup {
    let entries: Vec<_> = (0u32..)
        .zip(resources)
        .map(|(binding, resource)| wgpu::BindGroupEntry {
            binding,
            resource: resource.clone(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}

/// A fullscreen-triangle pipeline (`vs_main` of the module).
pub(super) struct PassDescriptor<'a> {
    pub label: &'a str,
    pub module: &'a wgpu::ShaderModule,
    /// Fragment entry point.
    pub entry: &'a str,
    pub groups: &'a [Option<&'a wgpu::BindGroupLayout>],
    /// Number of `Rgba16Float` colour targets.
    pub targets: usize,
    pub blend: Option<wgpu::BlendState>,
    pub depth: Option<wgpu::DepthStencilState>,
}

pub(super) fn create_pipeline(
    device: &wgpu::Device,
    pass: PassDescriptor<'_>,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(pass.label),
        bind_group_layouts: pass.groups,
        immediate_size: 0,
    });
    let target = wgpu::ColorTargetState {
        format: HDR_FORMAT,
        blend: pass.blend,
        write_mask: wgpu::ColorWrites::ALL,
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(pass.label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: pass.module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: pass.depth,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: pass.module,
            entry_point: Some(pass.entry),
            compilation_options: Default::default(),
            targets: &vec![Some(target); pass.targets],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// A shader module of `source`.
pub(super) fn create_module(
    device: &wgpu::Device,
    label: &str,
    source: String,
) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

/// A buffer holding `uniform`.
pub(super) fn uniform_buffer(
    gpu: &GpuContext,
    label: &str,
    uniform: &AtmosphereUniform,
) -> wgpu::Buffer {
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of::<AtmosphereUniform>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue
        .write_buffer(&buffer, 0, bytemuck::bytes_of(uniform));
    buffer
}

/// An `Rgba16Float` texture of `layers` layers that is rendered, sampled and
/// read back.
pub(super) fn create_table(
    device: &wgpu::Device,
    label: &str,
    [width, height]: [u32; 2],
    layers: u32,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// Clear `targets` and draw the pipeline's fullscreen triangle into them.
pub(super) fn draw_fullscreen(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    pipeline: &wgpu::RenderPipeline,
    groups: &[&wgpu::BindGroup],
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
    for (index, group) in (0u32..).zip(groups) {
        pass.set_bind_group(index, *group, &[]);
    }
    pass.draw(0..3, 0..1);
}
