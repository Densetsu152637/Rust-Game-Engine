//! Height fog with wind-advected noise, fog volumes and a froxel grid of shadowed
//! light.
//!
//! [`FOG_FEATURE`] (`engine.fog`, OpaqueEffects stage) is a participating
//! medium in front of opaque geometry and sky pixels: exponential height
//! fog (analytic optical depth) optionally modulated by 3D value noise that
//! drifts with a wind vector (marched in a bounded number of steps), lit by the
//! view's first directional light (Cornette-Shanks phase, the atmosphere's
//! sun and phase function) plus the view's ambient radiance.
//!
//! [`FogSettings::froxels`] adds a froxel grid in front of the camera: a compute
//! pass that shadows the sun inside the fog (light shafts) and scatters the
//! view's other directional, point, spot and area lights. Without a grid the sun
//! is unshadowed and is the only light in the fog.
//!
//! [`FogVolume`]s add boxes and ellipsoids of extra fog. The same medium is
//! published to the `engine::fog` WGSL module, so blended surfaces, water and the
//! reflected rays of `engine.ssr` see it too.
//!
//! The feature is disabled by default and does nothing for a view without
//! [`FogControls`] settings, so absent settings leave output unchanged. It runs
//! after `engine.ssr` and `engine.atmosphere.aerial`. See docs/rendering-fog.md
//! for the model, placement and limits.

mod budget;
mod controls;
mod froxel;
mod model;
mod volume;

use crate::clouds::CloudSurfaceUniform;
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{BoxResult, Context, Result, ensure};
use crate::feature::{FeatureDescriptor, FeatureRegistry, PipelineFeature, Stage};
use crate::targets::HDR_FORMAT;
use crate::view::ViewId;
use bytemuck::{Pod, Zeroable};

pub use budget::ShaftBudget;
pub use controls::FogControls;
use controls::{FogPlacement, ViewFog};
use froxel::Froxels;
pub use froxel::{
    FROXEL_DISTANCE_RANGE, FROXEL_SLICES_RANGE, FROXEL_TILES_RANGE, FroxelSettings, slice_end,
};
pub use model::{
    EXPONENT_LIMIT, NOISE_PERIOD, cell_value, fogged, fractal_noise, height_optical_depth,
    height_transmittance, modulation, noise_origin, optical_depth, source_radiance, value_noise,
};
use volume::FogVolumeUniform;
pub use volume::{
    FogRay, FogVolume, FogVolumeShape, MAX_FOG_VOLUMES, fogged_with_volumes, mean_albedo,
};

/// Fog on opaque geometry and sky pixels (OpaqueEffects stage).
pub const FOG_FEATURE: &str = "engine.fog";

/// Largest density at the base height, in 1/m.
pub const MAX_DENSITY: f32 = 10.0;
/// Largest height falloff, in 1/m.
pub const MAX_HEIGHT_FALLOFF: f32 = 1.0;
/// Largest absolute base height, in metres.
pub const MAX_BASE_HEIGHT: f32 = 1.0e7;
/// Largest directional, ambient or local light intensity multiplier.
pub const MAX_INTENSITY: f32 = 1000.0;
/// Largest distance integrated for sky pixels, in metres.
pub const MAX_SKY_DISTANCE: f32 = 1.0e6;
/// Allowed noise cell sizes, in metres.
pub const NOISE_SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.5..=1.0e5;
/// Allowed distances marched with noise, in metres.
pub const NOISE_DISTANCE_RANGE: std::ops::RangeInclusive<f32> = 1.0..=1.0e5;
/// Most noise steps per pixel.
pub const MAX_NOISE_STEPS: u32 = 64;
/// Most noise octaves.
pub const MAX_NOISE_OCTAVES: u32 = 4;
/// Largest wind speed per axis, in m/s.
pub const MAX_WIND: f32 = 200.0;

/// Physical and noise parameters of one fog. Lengths are metres, rates 1/m.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogSettings {
    /// Extinction at the base height, 1/m; zero disables the fog.
    pub density: f32,
    /// Exponential decay of the density with height, 1/m (zero: uniform fog).
    pub height_falloff: f32,
    /// World height at which the density equals `density`, metres.
    pub base_height: f32,
    /// Scattering albedo (fog colour under white light), per channel.
    pub albedo: [f32; 3],
    /// Cornette-Shanks asymmetry in `-0.99..=0.99` (positive: forward).
    pub anisotropy: f32,
    /// Multiplies the in-scatter of the sun and, with
    /// [`froxels`](Self::froxels), of the other directional lights.
    pub sun_intensity: f32,
    /// Multiplies the ambient in-scatter.
    pub ambient_intensity: f32,
    /// Distance integrated for sky pixels (far-plane depth); zero leaves the
    /// sky untouched.
    pub sky_distance: f32,
    /// Strength of the noise modulation `1 +- amount`; zero turns noise off.
    pub noise_amount: f32,
    /// Noise cell size, metres.
    pub noise_scale: f32,
    /// Distance from the camera marched with noise; beyond it the density is
    /// the unmodulated height fog.
    pub noise_distance: f32,
    /// Noise segments per pixel, `1..=64`.
    pub noise_steps: u32,
    /// Noise octaves, `1..=4`: each has half the cell size and half the weight
    /// of the one before, and the sum keeps the range of a single octave.
    pub noise_octaves: u32,
    /// Selects one of the noise patterns.
    pub noise_seed: u32,
    /// Wind that advects the noise, m/s.
    pub wind: [f32; 3],
    /// The froxel grid of shadowed light; `None` leaves the sun unshadowed and
    /// every other light out of the fog.
    pub froxels: Option<FroxelSettings>,
}

impl Default for FogSettings {
    fn default() -> Self {
        Self {
            density: 0.01,
            height_falloff: 0.1,
            base_height: 0.0,
            albedo: [0.8, 0.85, 0.9],
            anisotropy: 0.3,
            sun_intensity: 1.0,
            ambient_intensity: 1.0,
            sky_distance: 10_000.0,
            noise_amount: 0.0,
            noise_scale: 20.0,
            noise_distance: 300.0,
            noise_steps: 16,
            noise_octaves: 1,
            noise_seed: 0,
            wind: [0.0; 3],
            froxels: None,
        }
    }
}

impl FogSettings {
    /// Check every setting against its documented range.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for a value that is not
    /// finite or out of range.
    pub fn validate(&self) -> Result<()> {
        let within = |v: f32, max: f32| v.is_finite() && (0.0..=max).contains(&v);
        ensure!(
            within(self.density, MAX_DENSITY),
            "fog density must be 0..=10 per metre"
        );
        ensure!(
            within(self.height_falloff, MAX_HEIGHT_FALLOFF),
            "fog height falloff must be 0..=1 per metre"
        );
        ensure!(
            self.base_height.is_finite() && self.base_height.abs() <= MAX_BASE_HEIGHT,
            "fog base height must be within +-1e7 metres"
        );
        ensure!(
            self.albedo.into_iter().all(|v| within(v, 1.0)),
            "fog albedo must be 0..=1 per channel"
        );
        ensure!(
            self.anisotropy.is_finite() && self.anisotropy.abs() <= 0.99,
            "fog anisotropy must be -0.99..=0.99"
        );
        ensure!(
            within(self.sun_intensity, MAX_INTENSITY)
                && within(self.ambient_intensity, MAX_INTENSITY),
            "fog sun and ambient intensity must be 0..=1000"
        );
        ensure!(
            within(self.sky_distance, MAX_SKY_DISTANCE),
            "fog sky distance must be 0..=1e6 metres"
        );
        ensure!(
            within(self.noise_amount, 1.0),
            "fog noise amount must be 0..=1"
        );
        ensure!(
            self.noise_scale.is_finite() && NOISE_SCALE_RANGE.contains(&self.noise_scale),
            "fog noise scale must be 0.5..=1e5 metres"
        );
        ensure!(
            self.noise_distance.is_finite() && NOISE_DISTANCE_RANGE.contains(&self.noise_distance),
            "fog noise distance must be 1..=1e5 metres"
        );
        ensure!(
            (1..=MAX_NOISE_STEPS).contains(&self.noise_steps),
            "fog noise steps must be 1..=64"
        );
        ensure!(
            (1..=MAX_NOISE_OCTAVES).contains(&self.noise_octaves),
            "fog noise octaves must be 1..=4"
        );
        ensure!(
            self.wind
                .into_iter()
                .all(|v| v.is_finite() && v.abs() <= MAX_WIND),
            "fog wind must be within +-200 m/s per axis"
        );
        self.froxels.map_or(Ok(()), |froxels| froxels.validate())
    }

    /// Whether the fog of the air changes any pixel at all.
    pub fn is_visible(&self) -> bool {
        self.density > 0.0
    }
}

/// A fog and where one camera sits in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogFrame {
    /// The fog.
    pub settings: FogSettings,
    /// Absolute camera position in world coordinates (floating origin
    /// included), metres. Sum the applied origin and the origin-relative
    /// camera position in `f64` before narrowing: see [`absolute_position`].
    pub camera_position: [f64; 3],
    /// Scene clock in seconds. It drives the wind only, so the same time gives
    /// the same fog.
    pub time: f64,
}

impl FogFrame {
    /// A validated frame.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for invalid settings, camera
    /// position or time.
    pub fn new(settings: FogSettings, camera_position: [f64; 3], time: f64) -> Result<Self> {
        settings.validate()?;
        ensure!(
            camera_position.into_iter().all(f64::is_finite),
            "camera position must be finite"
        );
        ensure!(time.is_finite(), "fog time must be finite");
        Ok(Self {
            settings,
            camera_position,
            time,
        })
    }

    /// Camera height above the fog's base height, in `f64`.
    pub fn camera_height(&self) -> f64 {
        self.camera_position[1] - f64::from(self.settings.base_height)
    }

    /// The camera in wrapped noise space (see [`noise_origin`]).
    pub fn noise_origin(&self) -> [f64; 3] {
        noise_origin(
            self.camera_position,
            self.settings.wind,
            self.time,
            self.settings.noise_scale,
        )
    }
}

/// Absolute camera position under a floating origin: the applied origin plus
/// the camera's origin-relative position, summed per axis in `f64`.
pub fn absolute_position(applied_origin: [f64; 3], camera_local: [f32; 3]) -> [f64; 3] {
    std::array::from_fn(|k| applied_origin[k] + f64::from(camera_local[k]))
}

/// Register [`FogFeature`] (disabled by default) under its reserved `engine.`
/// name. Register it in the same registry as the atmosphere so the
/// after-aerial-perspective ordering applies.
///
/// # Errors
///
/// Returns [`Error::Invalid`](crate::Error::Invalid) if the feature cannot be
/// registered.
pub fn register_features(registry: &mut FeatureRegistry, controls: &FogControls) -> Result<()> {
    registry.register_engine(FogFeature::new(controls.clone()))
}

/// Register fog and request start/end timestamps for the froxel pass of one view.
/// Use the scene's device. Resolve slots 0 and 1 after rendering an active grid
/// and before rendering the next frame. Without timestamp support this registers
/// ordinary fog and returns `None`.
///
/// # Errors
///
/// Returns the registration error if the feature cannot be added.
pub fn register_profiled_features(
    registry: &mut FeatureRegistry,
    controls: &FogControls,
    device: &wgpu::Device,
    view: ViewId,
) -> Result<Option<wgpu::QuerySet>> {
    let mut feature = FogFeature::new(controls.clone());
    if device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("fog froxel timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: 2,
        });
        feature.timestamps = Some((view, queries));
    }
    let result = feature.timestamps.as_ref().map(|(_, set)| set.clone());
    registry.register_engine(feature)?;
    Ok(result)
}

/// `EngineFog` in `fog_medium.wgsl` before its volumes (std140: six `vec4`s).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct FogUniform {
    albedo: [f32; 4],
    medium: [f32; 4],
    noise: [f32; 4],
    origin: [f32; 4],
    lighting: [f32; 4],
    seed: [u32; 4],
}

impl FogUniform {
    /// The GPU uniform of `frame`.
    pub fn new(frame: &FogFrame) -> Self {
        let s = &frame.settings;
        let [r, g, b] = s.albedo;
        let [ox, oy, oz] = frame.noise_origin().map(|v| v as f32);
        Self {
            albedo: [r, g, b, s.anisotropy],
            medium: [
                s.density,
                s.height_falloff,
                frame.camera_height() as f32,
                s.sky_distance,
            ],
            noise: [
                s.noise_amount,
                1.0 / s.noise_scale,
                s.noise_distance,
                s.noise_steps as f32,
            ],
            origin: [ox, oy, oz, 0.0],
            lighting: [
                s.sun_intensity,
                s.ambient_intensity,
                s.froxels.map_or(0.0, |froxels| froxels.distance),
                s.froxels.map_or(0.0, |froxels| froxels.local_intensity),
            ],
            seed: [s.noise_seed, s.noise_octaves.saturating_sub(1), 0, 0],
        }
    }
}

/// `EngineFog` in `fog_medium.wgsl`: the medium of one view, its volumes and the clouds
/// in front of blended surfaces.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct FogViewUniform {
    medium: FogUniform,
    volumes: [FogVolumeUniform; MAX_FOG_VOLUMES],
    /// Zero without clouds; [`FeatureContext::publish_fog`] fills it in.
    pub(crate) clouds: CloudSurfaceUniform,
}

/// Byte size of [`FogViewUniform`].
pub(crate) const FOG_VIEW_UNIFORM_BYTES: u64 = std::mem::size_of::<FogViewUniform>() as u64;

impl FogViewUniform {
    /// Neither fog nor clouds.
    pub(crate) fn none() -> Self {
        Self::zeroed()
    }

    fn new(fog: &ViewFog) -> Self {
        let mut uniform = Self::none();
        uniform.medium = FogUniform::new(&fog.frame);
        if let Some(budget) = fog.budget {
            uniform.medium.origin[3] = (budget.local_lights + 1) as f32;
        }
        uniform.medium.seed[2] = fog.volumes.len() as u32;
        uniform.medium.seed[3] = u32::from(fog.placement == FogPlacement::BeyondWater);
        for (slot, volume) in uniform.volumes.iter_mut().zip(fog.volumes.iter()) {
            *slot = FogVolumeUniform::new(volume);
        }
        uniform
    }
}

/// What `engine.fog` publishes to `engine::fog` for one view and frame, or
/// `engine.clouds` in a view without fog.
pub(crate) struct FogInputs {
    /// The medium and its volumes.
    pub(crate) uniform: Box<FogViewUniform>,
    /// The froxel grid, already filled, or `None` without one.
    pub(crate) light: Option<wgpu::TextureView>,
}

const FOG_WGSL: &str = include_str!("wgsl/fog.wgsl");

/// Source of the `engine::fog` module: the clouds in front of surfaces, the medium, its
/// volumes and the functions surfaces call.
pub(crate) fn module_source() -> String {
    format!(
        "#import engine::lighting
#import engine::scatter
const ENGINE_FOG_NOISE_MASK: u32 = {}u;
const ENGINE_FOG_MAX_VOLUMES: u32 = {MAX_FOG_VOLUMES}u;
{}
{}
{}
{}",
        NOISE_PERIOD - 1,
        crate::clouds::surface_source(),
        include_str!("wgsl/fog_medium.wgsl"),
        include_str!("wgsl/fog_volumes.wgsl"),
        include_str!("wgsl/fog_surface.wgsl"),
    )
}

/// The uncomposed WGSL of the fog pass.
fn pass_source() -> String {
    format!("#import engine::fog\n{FOG_WGSL}")
}

struct Gpu {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    froxels: Froxels,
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

/// Group 1 of the fog pass: scene colour, scene depth, froxel grid and its sampler.
fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(FOG_FEATURE),
        entries: &[
            texture_entry(0, false),
            texture_entry(1, true),
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D3,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

fn create_gpu(setup: &FeatureSetup<'_>) -> Result<Gpu> {
    let device = &setup.gpu.device;
    let label = FOG_FEATURE;
    let source = setup
        .composer
        .compose(&pass_source())
        .context("composing engine.fog")?;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layout = create_layout(device);
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(&setup.layouts.view), Some(&layout)],
        immediate_size: 0,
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
                format: HDR_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    Ok(Gpu {
        layout,
        pipeline,
        froxels: Froxels::new(setup)?,
    })
}

/// Height fog with wind-advected noise, fog volumes and an optional froxel grid of
/// shadowed light, on opaque geometry and sky pixels. It also publishes the fog of the
/// view to the `engine::fog` WGSL module.
pub struct FogFeature {
    controls: FogControls,
    gpu: Option<Gpu>,
    timestamps: Option<(ViewId, wgpu::QuerySet)>,
}

impl FogFeature {
    /// The feature reading its per-view settings from `controls`.
    pub fn new(controls: FogControls) -> Self {
        Self {
            controls,
            gpu: None,
            timestamps: None,
        }
    }

    /// Free the froxel grid of a view that does not use one now.
    fn release_froxels(&mut self, view: ViewId) {
        if let Some(gpu) = &mut self.gpu {
            gpu.froxels.release(view);
        }
    }
}

impl PipelineFeature for FogFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(FOG_FEATURE, Stage::OpaqueEffects)
            // Reflections and decals are already in the scene colour, and the
            // thin atmosphere is applied first: the fog is the medium nearest
            // the camera.
            .after(crate::pipeline::names::SSR)
            .after(crate::atmosphere::ATMOSPHERE_AERIAL_FEATURE)
            // Clouds are composited first; the fog then covers them too.
            .after(crate::clouds::CLOUDS_FEATURE)
            .disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        self.gpu = Some(create_gpu(setup)?);
        Ok(())
    }

    fn forget_view(&mut self, view: ViewId) {
        let _ = self.controls.set(view, None);
        self.release_froxels(view);
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let Some(fog) = self.controls.view(ctx.view.id)? else {
            self.release_froxels(ctx.view.id);
            return Ok(());
        };
        let around_camera = fog.placement == FogPlacement::AroundCamera;
        let froxels = fog
            .frame
            .settings
            .froxels
            .filter(|_| around_camera && fog.is_visible());
        if froxels.is_none() {
            self.release_froxels(ctx.view.id);
        }
        if !fog.is_visible() {
            return Ok(());
        }
        let gpu = self.gpu.as_mut().context("fog not prepared")?;
        let grid = froxels.map(|mut settings| {
            if let Some(budget) = fog.budget {
                settings.grid = budget.grid(settings, ctx.view.render_size);
            }
            let queries = self
                .timestamps
                .as_ref()
                .filter(|(id, _)| *id == ctx.view.id)
                .map(|(_, set)| set);
            gpu.froxels.encode(ctx, &settings, queries)
        });
        // Every pass of the frame reads the uniform: it is written before they are
        // submitted.
        ctx.publish_fog(FogInputs {
            uniform: Box::new(FogViewUniform::new(&fog)),
            light: grid.clone(),
        });
        if around_camera {
            gpu.fog_scene(ctx, grid.as_ref())?;
        }
        Ok(())
    }
}

impl Gpu {
    /// Fog the opaque geometry and the sky of the scene colour.
    fn fog_scene(
        &self,
        ctx: &mut FeatureContext<'_>,
        grid: Option<&wgpu::TextureView>,
    ) -> Result<()> {
        let depth = ctx.depth()?.view.clone();
        let (source, destination) = ctx.opaque_effect_io()?;
        let bind = ctx
            .gpu
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(FOG_FEATURE),
                layout: &self.layout,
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
                        resource: wgpu::BindingResource::TextureView(
                            grid.unwrap_or(&self.froxels.unused),
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.froxels.sampler),
                    },
                ],
            });
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(FOG_FEATURE),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &destination,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, ctx.view_bind_group, &[]);
        pass.set_bind_group(1, &bind, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod volume_tests;
