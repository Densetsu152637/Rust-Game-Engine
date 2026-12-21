//! Per-view forward-Z maximum-depth pyramid and conservative visibility queries.
//! The caller owns frame ordering and must encode after scene depth is complete.
//!
//! [`HiZKernel`] holds the device-wide compute pipelines, [`HiZView`] the
//! pyramid of one view, and [`HiZKernel::encode`] rebuilds the pyramid and
//! answers a batch of [`VisibilityQuery`] values into a [`VisibilityOutput`].
//! [`reference_pyramid`] and [`reference_visibility`] are the exact CPU
//! reference of the GPU path.
//!
//! ```
//! use engine_render_hiz::{HiZKernel, VisibilityQuery};
//! use engine_render_wgpu::GpuContext;
//!
//! /// Encodes one query against `depth`, a 1280x720 `Depth32Float` texture.
//! fn occlusion(gpu: &GpuContext, depth: &wgpu::Texture) -> engine_render_hiz::Result<u32> {
//!     let kernel = HiZKernel::new(gpu)?;
//!     let view = kernel.create_view(gpu, [1280, 720], 1024)?;
//!     let mut encoder = gpu.device.create_command_encoder(&Default::default());
//!     let queries = [VisibilityQuery::new([0, 0, 64, 64], 0.5, false)];
//!     let output = kernel.encode(gpu, &mut encoder, &view, depth, [0, 0, 1280, 720], &queries)?;
//!     gpu.queue.submit([encoder.finish()]);
//!     Ok(output.count)
//! }
//! ```

#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod error;
mod reference;

pub use error::{HiZError, Result};
pub use reference::{reference_pyramid, reference_visibility};

use bytemuck::{Pod, Zeroable};
use engine_render_wgpu::GpuContext;
use wgpu::util::DeviceExt;

/// Maximum supported viewport edge. Keeps work and allocations predictable.
pub const MAX_EDGE: u32 = 4096;
/// Maximum number of bytes used by all pyramid mips in one view.
pub const MAX_PYRAMID_BYTES: u64 = 96 * 1024 * 1024;
/// Maximum queries encoded in one batch.
pub const MAX_QUERIES: u32 = 65_536;

const WORKGROUP: u32 = 8;
const QUERY_WORKGROUP: u32 = 64;

/// A conservative preprojected rectangle in viewport-local, half-open pixels.
///
/// The producer must enclose every pixel touched by the object's projected
/// bounds and provide the nearest possible forward-Z depth of the object.
/// Set `uncertain` for near-plane clipping or uncertain projection. This
/// kernel does not transform world-space bounds or choose an LOD.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct VisibilityQuery {
    /// Half-open `[x0, y0, x1, y1]` pixel rectangle, viewport-local.
    pub rect: [i32; 4],
    /// Nearest possible forward-Z depth of the object, `0..=1`.
    pub nearest_depth: f32,
    /// Nonzero when the projection is uncertain; such queries stay visible.
    pub uncertain: u32,
    /// Keeps the GPU layout 16-byte aligned; always zero.
    pub padding: [u32; 2],
}

impl VisibilityQuery {
    /// A query for `rect` at `nearest_depth`; `uncertain` forces it visible.
    ///
    /// ```
    /// use engine_render_hiz::VisibilityQuery;
    ///
    /// let query = VisibilityQuery::new([0, 0, 4, 4], 0.5, true);
    /// assert_eq!(query.uncertain, 1);
    /// ```
    #[must_use]
    pub fn new(rect: [i32; 4], nearest_depth: f32, uncertain: bool) -> Self {
        Self {
            rect,
            nearest_depth,
            uncertain: u32::from(uncertain),
            padding: [0; 2],
        }
    }
}

/// GPU output: one little-endian u32 per query, 1 visible or 0 occluded.
/// The caller can copy this buffer or bind it as a storage input to later GPU
/// work. Merely encoding a query does not suppress any renderer draw.
pub struct VisibilityOutput {
    /// Storage buffer of `count` little-endian `u32` results (at least 4 bytes).
    pub buffer: wgpu::Buffer,
    /// Number of queries encoded.
    pub count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params([u32; 4]);

fn texture_entry(binding: u32, sample_type: wgpu::TextureSampleType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn storage_texture_entry() -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 1,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: wgpu::TextureFormat::R32Float,
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        count: None,
    }
}

fn buffer_entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn compute_pipeline(
    device: &wgpu::Device,
    label: &'static str,
    layout: &wgpu::BindGroupLayout,
    shader: &'static str,
) -> wgpu::ComputePipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(shader.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout),
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    })
}

fn group(
    device: &wgpu::Device,
    label: &'static str,
    layout: &wgpu::BindGroupLayout,
    resources: &[wgpu::BindingResource<'_>],
) -> wgpu::BindGroup {
    let entries: Vec<_> = resources
        .iter()
        .enumerate()
        .map(|(i, resource)| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: resource.clone(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}

/// Device-owned immutable compute pipelines. Reuse across independent views.
pub struct HiZKernel {
    base_layout: wgpu::BindGroupLayout,
    reduce_layout: wgpu::BindGroupLayout,
    query_layout: wgpu::BindGroupLayout,
    base: wgpu::ComputePipeline,
    reduce: wgpu::ComputePipeline,
    query: wgpu::ComputePipeline,
}

/// Returns `error` unless `condition` holds.
fn ensure(condition: bool, error: HiZError) -> Result<()> {
    if condition { Ok(()) } else { Err(error) }
}

/// Checks the adapter and device capabilities the kernels need.
fn check_device(gpu: &GpuContext) -> Result<()> {
    let features = gpu
        .adapter
        .get_texture_format_features(wgpu::TextureFormat::R32Float);
    ensure(
        features.allowed_usages.contains(
            wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        ),
        HiZError::Unsupported("R32Float storage and sampled texture usage unavailable"),
    )?;
    let limits = gpu.device.limits();
    let checks = [
        (
            limits.max_compute_workgroup_size_x >= 64
                && limits.max_compute_workgroup_size_y >= 8
                && limits.max_compute_workgroup_size_z >= 1
                && limits.max_compute_invocations_per_workgroup >= 64,
            "Hi-Z compute kernels require workgroups up to 64x1x1 and 8x8x1",
        ),
        (
            limits.max_bind_groups >= 1 && limits.max_bindings_per_bind_group >= 4,
            "one bind group with four bindings required",
        ),
        (
            limits.max_uniform_buffer_binding_size >= 16,
            "16-byte uniform buffer binding required",
        ),
        (
            limits.max_storage_textures_per_shader_stage >= 1,
            "one storage texture binding required",
        ),
        (
            limits.max_sampled_textures_per_shader_stage >= 1,
            "one sampled texture binding required",
        ),
        (
            limits.max_storage_buffers_per_shader_stage >= 2,
            "two storage buffer bindings required",
        ),
        (
            limits.max_uniform_buffers_per_shader_stage >= 1,
            "one uniform binding required",
        ),
    ];
    for (supported, requirement) in checks {
        ensure(supported, HiZError::Unsupported(requirement))?;
    }
    Ok(())
}

/// Checks the source depth texture, viewport and query count of an encode.
fn check_source(
    view: &HiZView,
    depth: &wgpu::Texture,
    viewport: [u32; 4],
    queries: usize,
) -> Result<()> {
    ensure(
        viewport[2] == view.size[0] && viewport[3] == view.size[1],
        HiZError::InvalidSource("viewport must match Hi-Z view size"),
    )?;
    ensure(
        depth.format() == wgpu::TextureFormat::Depth32Float,
        HiZError::InvalidSource("source must be Depth32Float"),
    )?;
    ensure(
        depth.dimension() == wgpu::TextureDimension::D2
            && depth.sample_count() == 1
            && depth.size().depth_or_array_layers == 1,
        HiZError::InvalidSource("source must be single-layer, single-sample 2D"),
    )?;
    ensure(
        depth.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING),
        HiZError::InvalidSource("source depth needs TEXTURE_BINDING usage"),
    )?;
    let end_x = viewport[0].checked_add(viewport[2]);
    let end_y = viewport[1].checked_add(viewport[3]);
    ensure(
        end_x.is_some_and(|x| x <= depth.width()) && end_y.is_some_and(|y| y <= depth.height()),
        HiZError::InvalidSource("viewport exceeds source depth"),
    )?;
    ensure(
        queries <= view.capacity as usize,
        HiZError::TooManyQueries {
            count: queries,
            capacity: view.capacity,
        },
    )
}

impl HiZKernel {
    /// Creates the compute pipelines on `gpu`'s device.
    ///
    /// # Errors
    ///
    /// [`HiZError::Unsupported`] when the adapter lacks `R32Float` storage and
    /// sampled usage, or the device lacks the workgroup sizes or bindings the
    /// kernels need. Nothing is created on the device then.
    pub fn new(gpu: &GpuContext) -> Result<Self> {
        check_device(gpu)?;
        let depth = texture_entry(0, wgpu::TextureSampleType::Depth);
        let float = texture_entry(0, wgpu::TextureSampleType::Float { filterable: false });
        let storage = storage_texture_entry();
        let uniform = buffer_entry(2, wgpu::BufferBindingType::Uniform);
        let base_layout = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("hiz base"),
                entries: &[depth, storage, uniform],
            });
        let reduce_layout = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("hiz reduce"),
                entries: &[float, storage, uniform],
            });
        let query_layout = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("hiz query"),
                entries: &[
                    float,
                    buffer_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                    buffer_entry(2, wgpu::BufferBindingType::Storage { read_only: false }),
                    buffer_entry(3, wgpu::BufferBindingType::Uniform),
                ],
            });
        let base = compute_pipeline(
            &gpu.device,
            "hiz base",
            &base_layout,
            include_str!("base.wgsl"),
        );
        let reduce = compute_pipeline(
            &gpu.device,
            "hiz reduce",
            &reduce_layout,
            include_str!("reduce.wgsl"),
        );
        let query = compute_pipeline(
            &gpu.device,
            "hiz query",
            &query_layout,
            include_str!("query.wgsl"),
        );
        Ok(Self {
            base_layout,
            reduce_layout,
            query_layout,
            base,
            reduce,
            query,
        })
    }

    /// Allocates the pyramid of one `size` view answering up to `capacity`
    /// queries per encode.
    ///
    /// # Errors
    ///
    /// [`HiZError::InvalidSize`], [`HiZError::PyramidTooLarge`] or
    /// [`HiZError::CapacityTooLarge`] for sizes and capacities outside the
    /// crate limits, and [`HiZError::DeviceLimit`] when the view or its query
    /// buffers exceed a limit of this device.
    pub fn create_view(&self, gpu: &GpuContext, size: [u32; 2], capacity: u32) -> Result<HiZView> {
        HiZView::new(gpu, size, capacity)
    }

    /// Fully overwrite the pyramid and optionally write a new visibility
    /// buffer. Submit this encoder after all depth writes for this view.
    /// The source must be a single-sample Depth32Float 2D texture with
    /// TEXTURE_BINDING usage. The viewport is [x, y, width, height] within it.
    ///
    /// # Errors
    ///
    /// [`HiZError::InvalidSource`] when the viewport size differs from the
    /// view or exceeds the source, or the source breaks the texture contract
    /// above; [`HiZError::TooManyQueries`] when `queries` exceeds the view
    /// capacity. Nothing is encoded then.
    pub fn encode(
        &self,
        gpu: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        view: &HiZView,
        depth: &wgpu::Texture,
        viewport: [u32; 4],
        queries: &[VisibilityQuery],
    ) -> Result<VisibilityOutput> {
        check_source(view, depth, viewport, queries.len())?;
        self.encode_pyramid(gpu, encoder, view, depth, viewport);
        let bytes = (queries.len() as u64).max(1) * 4;
        let output = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hiz visibility"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        if !queries.is_empty() {
            self.encode_queries(gpu, encoder, view, queries, &output);
        }
        Ok(VisibilityOutput {
            buffer: output,
            count: queries.len() as u32,
        })
    }

    /// Writes mip 0 from the source viewport, then reduces every later mip.
    fn encode_pyramid(
        &self,
        gpu: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        view: &HiZView,
        depth: &wgpu::Texture,
        viewport: [u32; 4],
    ) {
        let source = depth.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2),
            ..Default::default()
        });
        let params = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("hiz viewport"),
                contents: bytemuck::bytes_of(&Params(viewport)),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let base_group = group(
            &gpu.device,
            "hiz base",
            &self.base_layout,
            &[
                wgpu::BindingResource::TextureView(&source),
                wgpu::BindingResource::TextureView(&view.mips[0]),
                params.as_entire_binding(),
            ],
        );
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("hiz base"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.base);
            pass.set_bind_group(0, &base_group, &[]);
            pass.dispatch_workgroups(
                view.size[0].div_ceil(WORKGROUP),
                view.size[1].div_ceil(WORKGROUP),
                1,
            );
        }
        for level in 1..view.dimensions.len() {
            let src = view.dimensions[level - 1];
            let dst = view.dimensions[level];
            let dimensions = Params([src[0], src[1], dst[0], dst[1]]);
            let params = gpu
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("hiz mip dimensions"),
                    contents: bytemuck::bytes_of(&dimensions),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let bind = group(
                &gpu.device,
                "hiz reduce",
                &self.reduce_layout,
                &[
                    wgpu::BindingResource::TextureView(&view.mips[level - 1]),
                    wgpu::BindingResource::TextureView(&view.mips[level]),
                    params.as_entire_binding(),
                ],
            );
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("hiz reduce"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.reduce);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups(dst[0].div_ceil(WORKGROUP), dst[1].div_ceil(WORKGROUP), 1);
        }
    }

    /// Answers a non-empty query batch against the finished pyramid.
    fn encode_queries(
        &self,
        gpu: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        view: &HiZView,
        queries: &[VisibilityQuery],
        output: &wgpu::Buffer,
    ) {
        let input = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("hiz queries"),
                contents: bytemuck::cast_slice(queries),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let params = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("hiz query params"),
                contents: bytemuck::bytes_of(&Params([
                    view.size[0],
                    view.size[1],
                    queries.len() as u32,
                    view.mips.len() as u32,
                ])),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bind = group(
            &gpu.device,
            "hiz query",
            &self.query_layout,
            &[
                wgpu::BindingResource::TextureView(&view.all),
                input.as_entire_binding(),
                output.as_entire_binding(),
                params.as_entire_binding(),
            ],
        );
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("hiz query"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.query);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups((queries.len() as u32).div_ceil(QUERY_WORKGROUP), 1, 1);
    }
}

/// Resources for one view. Recreate on resize, or call `resize`. Each encode
/// overwrites every mip before any query, so there is no previous-frame input.
pub struct HiZView {
    texture: wgpu::Texture,
    all: wgpu::TextureView,
    mips: Vec<wgpu::TextureView>,
    dimensions: Vec<[u32; 2]>,
    size: [u32; 2],
    capacity: u32,
}

/// Checks a view's size and capacity against this device's limits.
fn check_view_limits(
    gpu: &GpuContext,
    size: [u32; 2],
    dimensions: &[[u32; 2]],
    capacity: u32,
) -> Result<()> {
    let limits = gpu.device.limits();
    ensure(
        size[0] <= limits.max_texture_dimension_2d && size[1] <= limits.max_texture_dimension_2d,
        HiZError::DeviceLimit("view exceeds device 2D texture limit"),
    )?;
    ensure(
        dimensions.iter().all(|d| {
            d[0].div_ceil(WORKGROUP) <= limits.max_compute_workgroups_per_dimension
                && d[1].div_ceil(WORKGROUP) <= limits.max_compute_workgroups_per_dimension
        }),
        HiZError::DeviceLimit("view exceeds compute dispatch limit"),
    )?;
    ensure(
        capacity.div_ceil(QUERY_WORKGROUP) <= limits.max_compute_workgroups_per_dimension,
        HiZError::DeviceLimit("query count exceeds compute dispatch limit"),
    )?;
    let input_bytes = u64::from(capacity) * std::mem::size_of::<VisibilityQuery>() as u64;
    let output_bytes = u64::from(capacity).max(1) * 4;
    ensure(
        input_bytes <= limits.max_buffer_size
            && input_bytes <= limits.max_storage_buffer_binding_size,
        HiZError::DeviceLimit("query input exceeds device storage buffer limit"),
    )?;
    ensure(
        output_bytes <= limits.max_buffer_size
            && output_bytes <= limits.max_storage_buffer_binding_size,
        HiZError::DeviceLimit("query output exceeds device storage buffer limit"),
    )
}

impl HiZView {
    fn new(gpu: &GpuContext, size: [u32; 2], capacity: u32) -> Result<Self> {
        let dimensions = mip_dimensions(size)?;
        ensure(
            capacity <= MAX_QUERIES,
            HiZError::CapacityTooLarge(capacity),
        )?;
        check_view_limits(gpu, size, &dimensions, capacity)?;
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hiz pyramid"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: dimensions.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let all = texture.create_view(&Default::default());
        let mips = (0..dimensions.len() as u32)
            .map(|i| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: i,
                    mip_level_count: Some(1),
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    ..Default::default()
                })
            })
            .collect();
        Ok(Self {
            texture,
            all,
            mips,
            dimensions,
            size,
            capacity,
        })
    }

    /// Reallocates the pyramid for `size`, keeping the capacity. Does nothing
    /// when the size is unchanged.
    ///
    /// # Errors
    ///
    /// The errors of [`HiZKernel::create_view`]; the view is unchanged then.
    pub fn resize(&mut self, gpu: &GpuContext, size: [u32; 2]) -> Result<()> {
        if self.size != size {
            *self = Self::new(gpu, size, self.capacity)?;
        }
        Ok(())
    }

    /// Viewport size of the pyramid's base mip.
    #[must_use]
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Most queries one encode may answer.
    #[must_use]
    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Dimensions of every mip, base first.
    #[must_use]
    pub fn mip_dimensions(&self) -> &[[u32; 2]] {
        &self.dimensions
    }

    /// The `R32Float` pyramid texture, for readback or later GPU work.
    #[must_use]
    pub fn texture(&self) -> &wgpu::Texture {
        &self.texture
    }
}

/// Standard wgpu mip dimensions, with checked memory accounting.
///
/// ```
/// let mips = engine_render_hiz::mip_dimensions([5, 3])?;
/// assert_eq!(mips, [[5, 3], [2, 1], [1, 1]]);
/// # Ok::<(), engine_render_hiz::HiZError>(())
/// ```
///
/// # Errors
///
/// [`HiZError::InvalidSize`] when an edge is zero or above [`MAX_EDGE`], and
/// [`HiZError::PyramidTooLarge`] when the mips exceed [`MAX_PYRAMID_BYTES`].
pub fn mip_dimensions(size: [u32; 2]) -> Result<Vec<[u32; 2]>> {
    ensure(
        size[0] > 0 && size[1] > 0 && size[0] <= MAX_EDGE && size[1] <= MAX_EDGE,
        HiZError::InvalidSize(size),
    )?;
    let mut dimensions = Vec::new();
    let mut current = size;
    let mut bytes = 0u64;
    loop {
        bytes = bytes
            .checked_add(u64::from(current[0]) * u64::from(current[1]) * 4)
            .ok_or(HiZError::PyramidTooLarge)?;
        ensure(bytes <= MAX_PYRAMID_BYTES, HiZError::PyramidTooLarge)?;
        dimensions.push(current);
        if current == [1, 1] {
            break;
        }
        current = [(current[0] / 2).max(1), (current[1] / 2).max(1)];
    }
    Ok(dimensions)
}
