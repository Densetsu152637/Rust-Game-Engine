//! The froxel grid of the fog: a view-aligned 3D texture of the light inside
//! the medium, filled by `wgsl/fog_froxel.wgsl` once per view and frame and
//! read by the fog pass.
//!
//! A column of the grid covers one tile of the render target; its slices end at
//! [`slice_end`], quadratically spaced from the camera to
//! [`FroxelSettings::distance`]. The grid size does not depend on the render
//! size, and every frame computes the whole grid from that frame's inputs, so
//! there is neither a resize path nor a history to reset.

use super::{FOG_MEDIUM_WGSL, MAX_INTENSITY, noise_mask};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{Context, Result, ensure};
use crate::shader::SCATTER_WGSL;
use crate::view::ViewId;
use std::collections::HashMap;
use std::ops::RangeInclusive;

/// Allowed columns and rows of the froxel grid.
pub const FROXEL_TILES_RANGE: RangeInclusive<u32> = 16..=256;
/// Allowed depth slices of the froxel grid.
pub const FROXEL_SLICES_RANGE: RangeInclusive<u32> = 8..=128;
/// Allowed distances covered by the froxel grid, in metres.
pub const FROXEL_DISTANCE_RANGE: RangeInclusive<f32> = 1.0..=1000.0;

/// Format of the froxel grid; `froxels_out` in the shader.
const FROXEL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Edge of a workgroup of `cs_main`, in froxel columns.
const WORKGROUP_EDGE: u32 = 8;
const LABEL: &str = "engine.fog.froxels";

const FROXEL_WGSL: &str = include_str!("../wgsl/fog_froxel.wgsl");

/// The froxel grid of a fog: shadowed sunlight (light shafts) and the light of
/// every other light within [`distance`](Self::distance) of the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FroxelSettings {
    /// Columns, rows and depth slices.
    pub grid: [u32; 3],
    /// Distance from the camera covered by the grid, metres. Beyond it the sun
    /// is unshadowed and no other light scatters.
    pub distance: f32,
    /// Multiplies the in-scatter of point, spot and area lights; zero leaves
    /// them out of the fog.
    pub local_intensity: f32,
}

impl Default for FroxelSettings {
    fn default() -> Self {
        Self {
            grid: [160, 90, 64],
            distance: 100.0,
            local_intensity: 1.0,
        }
    }
}

impl FroxelSettings {
    /// Check every setting against its documented range.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for a value that is not
    /// finite or out of range.
    pub fn validate(&self) -> Result<()> {
        let [columns, rows, slices] = self.grid;
        ensure!(
            FROXEL_TILES_RANGE.contains(&columns)
                && FROXEL_TILES_RANGE.contains(&rows)
                && FROXEL_SLICES_RANGE.contains(&slices),
            "fog froxel grid must be 16..=256 columns and rows and 8..=128 slices"
        );
        ensure!(
            FROXEL_DISTANCE_RANGE.contains(&self.distance),
            "fog froxel distance must be 1..=1000 metres"
        );
        ensure!(
            (0.0..=MAX_INTENSITY).contains(&self.local_intensity),
            "fog local light intensity must be 0..=1000"
        );
        Ok(())
    }

    /// Workgroups of one dispatch.
    pub(super) fn workgroups(&self) -> [u32; 2] {
        [
            self.grid[0].div_ceil(WORKGROUP_EDGE),
            self.grid[1].div_ceil(WORKGROUP_EDGE),
        ]
    }
}

/// Distance from the camera to the end of slice `slice` (from zero) of a grid
/// with `slices` slices over `distance` metres.
pub fn slice_end(slice: u32, slices: u32, distance: f64) -> f64 {
    let u = f64::from(slice + 1) / f64::from(slices);
    distance * u * u
}

/// The uncomposed WGSL of the froxel pass.
pub(super) fn pass_source() -> String {
    let mask = noise_mask();
    format!(
        "#import engine::view
#import engine::lighting
{mask}
{SCATTER_WGSL}
{FOG_MEDIUM_WGSL}
{FROXEL_WGSL}"
    )
}

/// The grid of one view.
struct Grid {
    size: [u32; 3],
    view: wgpu::TextureView,
}

/// Device objects of the froxel pass and the grid of every view that uses it.
pub(super) struct Froxels {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    /// Linear and clamped, for reading a grid in the fog pass.
    pub sampler: wgpu::Sampler,
    /// Bound by the fog pass of a view without a grid, which never reads it.
    pub unused: wgpu::TextureView,
    grids: HashMap<ViewId, Grid>,
}

fn create_grid(device: &wgpu::Device, label: &str, size: [u32; 3]) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: size[2],
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: FROXEL_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(LABEL),
        entries: &[
            super::uniform_entry(wgpu::ShaderStages::COMPUTE),
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format: FROXEL_FORMAT,
                    view_dimension: wgpu::TextureViewDimension::D3,
                },
                count: None,
            },
        ],
    })
}

impl Froxels {
    pub fn new(setup: &FeatureSetup<'_>) -> Result<Self> {
        let device = &setup.gpu.device;
        let source = setup
            .composer
            .compose(&pass_source())
            .context("composing the froxel pass of engine.fog")?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(LABEL),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let layout = create_layout(device);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(LABEL),
            bind_group_layouts: &[Some(&setup.layouts.view), Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(LABEL),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some(LABEL),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Ok(Self {
            layout,
            pipeline,
            sampler,
            unused: create_grid(device, "engine.fog.froxels.unused", [1; 3]),
            grids: HashMap::new(),
        })
    }

    /// Drop the grid of `view`, if it has one.
    pub fn release(&mut self, view: ViewId) {
        self.grids.remove(&view);
    }

    /// Fill the grid of the context's view and return it. `uniform` holds the
    /// [`super::FogUniform`] of the frame `settings` belongs to.
    pub fn encode(
        &mut self,
        ctx: &mut FeatureContext<'_>,
        settings: &FroxelSettings,
        uniform: &wgpu::Buffer,
    ) -> wgpu::TextureView {
        let device = &ctx.gpu.device;
        let grid = self
            .grids
            .get(&ctx.view.id)
            .filter(|grid| grid.size == settings.grid)
            .map(|grid| grid.view.clone());
        let grid = grid.unwrap_or_else(|| {
            let view = create_grid(device, LABEL, settings.grid);
            self.grids.insert(
                ctx.view.id,
                Grid {
                    size: settings.grid,
                    view: view.clone(),
                },
            );
            view
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(LABEL),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&grid),
                },
            ],
        });
        let [x, y] = settings.workgroups();
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(LABEL),
                timestamp_writes: None,
            });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, ctx.view_bind_group, &[]);
        pass.set_bind_group(1, &bind, &[]);
        pass.dispatch_workgroups(x, y, 1);
        drop(pass);
        grid
    }
}
