//! Optional planar pool lighting for an overhead main view looking down -Z.

use crate::{FluidSurface, FluidSurfaceSink};
use engine_render_pipeline::{BoxResult, FeatureContext, ViewData, ViewId};
use std::sync::{Arc, OnceLock};
use wgpu::util::DeviceExt;

const SHADER: &str = include_str!("wgsl/caustics.wgsl");

/// Select the lighting algorithm. Omit the sink to disable the effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Project every wet sample.
    Full,
    /// Project one sample per 2x2 block, keeping full receiver visibility.
    Half,
    /// Use a fixed light pattern without refraction.
    Projected,
}

impl Mode {
    fn stride(self) -> u32 {
        match self {
            Self::Half => 2,
            Self::Full | Self::Projected => 1,
        }
    }

    fn scratch(self, width: u32, height: u32) -> BoxResult<u64> {
        let stride = self.stride();
        let pixels = u64::from(width) * u64::from(height);
        // Even if every source focuses on one cell, 256 units per ray fit u32.
        if pixels == 0 || pixels > 12_000_000 {
            return Err("pool exceeds the supported 1..=12000000 pixels".into());
        }
        if !width.is_multiple_of(stride) || !height.is_multiple_of(stride) {
            return Err("half resolution needs even pool dimensions".into());
        }
        Ok(match self {
            Self::Projected => 4,
            _ => 4 * pixels / u64::from(stride * stride),
        })
    }
}

/// A reusable pool material producer. Clone the output texture and fallback
/// handle before moving the sink into [`crate::FluidFeature::with_surface`].
pub struct Caustics {
    mode: Mode,
    tiles: wgpu::TextureView,
    output: wgpu::Texture,
    view: wgpu::TextureView,
    energy: wgpu::Buffer,
    scatter: wgpu::ComputePipeline,
    resolve: wgpu::ComputePipeline,
    params: wgpu::Buffer,
    pattern: wgpu::Buffer,
    fallback: Arc<OnceLock<&'static str>>,
}

fn check_image(image: &wgpu::Texture) -> BoxResult<()> {
    if image.format() != wgpu::TextureFormat::Rgba8Unorm
        || image.dimension() != wgpu::TextureDimension::D2
        || image.depth_or_array_layers() != 1
        || image.sample_count() != 1
        || !image.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING)
    {
        return Err("expected a sampleable 2D RGBA8Unorm pool image".into());
    }
    Ok(())
}

impl Caustics {
    /// Create a pass for a linear RGB floor. Alpha is wet light visibility
    /// (zero for dry or shadowed receivers). Use the same device throughout.
    ///
    /// # Errors
    ///
    /// Rejects invalid images, unsupported dispatch limits or oversized pools.
    pub fn new(device: &wgpu::Device, tiles: &wgpu::Texture, mode: Mode) -> BoxResult<Self> {
        check_image(tiles)?;
        let bytes = mode.scratch(tiles.width(), tiles.height())?;
        let limits = device.limits();
        if bytes > limits.max_storage_buffer_binding_size
            || bytes > limits.max_buffer_size
            || limits.max_compute_invocations_per_workgroup < 64
            || limits.max_compute_workgroup_size_x < 8
            || limits.max_compute_workgroup_size_y < 8
            || limits.max_storage_textures_per_shader_stage == 0
            || limits.max_storage_buffers_per_shader_stage == 0
            || tiles.width().max(tiles.height()).div_ceil(8)
                > limits.max_compute_workgroups_per_dimension
        {
            return Err("pool lighting exceeds compute limits".into());
        }
        let output = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lit pool"),
            size: tiles.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let energy = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pool irradiance"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pool lighting"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let params = |stride: u32, pattern: u32| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("pool parameters"),
                contents: bytemuck::bytes_of(&[stride, pattern, 0, 0]),
                usage: wgpu::BufferUsages::UNIFORM,
            })
        };
        Ok(Self {
            mode,
            tiles: tiles.create_view(&Default::default()),
            view: output.create_view(&Default::default()),
            output,
            energy,
            scatter: pipeline("scatter"),
            resolve: pipeline("resolve"),
            params: params(mode.stride(), 0),
            pattern: params(1, 1),
            fallback: Arc::default(),
        })
    }

    /// Linear RGBA8 floor after encoding. Alpha retains the input visibility.
    pub fn output(&self) -> &wgpu::Texture {
        &self.output
    }

    /// First reason the sink selected the projected fallback, if any.
    pub fn fallback(&self) -> Arc<OnceLock<&'static str>> {
        self.fallback.clone()
    }

    /// Encode using the current surface normal image or the projected fallback
    /// when unavailable. Supply two timestamp slots starting at zero if enabled.
    ///
    /// # Errors
    ///
    /// Rejects invalid or mismatched normal images.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        normals: Option<&wgpu::Texture>,
        queries: Option<&wgpu::QuerySet>,
    ) -> BoxResult<Mode> {
        if let Some(image) = normals {
            check_image(image)?;
            if image.size() != self.output.size() {
                return Err("normal and floor dimensions must match".into());
            }
        }
        let normal_view = normals.map(|image| image.create_view(&Default::default()));
        let mode = if normals.is_some() {
            self.mode
        } else {
            Mode::Projected
        };
        let projected = mode == Mode::Projected;
        let params = if projected {
            &self.pattern
        } else {
            encoder.clear_buffer(&self.energy, 0, None);
            &self.params
        };
        let normal = normal_view.as_ref().unwrap_or(&self.tiles);
        let entries = [
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(normal),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&self.tiles),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: self.energy.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: params.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(&self.view),
            },
        ];
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("pool lighting"),
            timestamp_writes: queries.map(|query_set| wgpu::ComputePassTimestampWrites {
                query_set,
                beginning_of_pass_write_index: Some(0),
                end_of_pass_write_index: Some(1),
            }),
        });
        let mut dispatch = |pipeline: &wgpu::ComputePipeline, count: usize, stride: u32| {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pool inputs"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries[..count],
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(
                (self.output.width() / stride).div_ceil(8),
                (self.output.height() / stride).div_ceil(8),
                1,
            );
        };
        if !projected {
            dispatch(&self.scatter, 4, mode.stride());
        }
        dispatch(&self.resolve, 5, 1);
        Ok(mode)
    }
}

impl FluidSurfaceSink for Caustics {
    fn requests(&self, view: &ViewData) -> bool {
        view.id == ViewId::MAIN
    }

    fn consume(
        &mut self,
        ctx: &mut FeatureContext<'_>,
        surface: Result<&FluidSurface, &'static str>,
    ) -> BoxResult<()> {
        let normals = match surface {
            Ok(images) => Some(&images.normal.texture),
            Err(reason) => {
                self.fallback.get_or_init(|| reason);
                None
            }
        };
        self.encode(&ctx.gpu.device, ctx.encoder, normals, None)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_validates_without_an_adapter() {
        let module = naga::front::wgsl::parse_str(SHADER).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn storage_is_bounded_even_if_all_rays_converge() {
        assert_eq!(Mode::Full.scratch(128, 128).unwrap(), 65536);
        assert_eq!(Mode::Half.scratch(128, 128).unwrap(), 16384);
        assert_eq!(Mode::Projected.scratch(128, 128).unwrap(), 4);
        assert!(Mode::Half.scratch(127, 128).is_err());
        assert!(Mode::Full.scratch(4096, 4096).is_err());
        assert!(Mode::Full.scratch(u32::MAX, u32::MAX).is_err());
    }
}
