//! The GPU side of pool upkeep: the pipelines of `particles_order.wgsl` and the
//! per-emitter draw list, indirect arguments and parameters they work on.

use super::bindings::{storage_entry, uniform_entry};
use super::order::{
    DRAW_ARGS_BYTES, ENTRY_BYTES, ORDER_UNIFORM_BYTES, OrderUniform, SORT_STEP_BYTES, SortStep,
    VIEW_Z_OFFSET, sort_count, sort_steps,
};
use super::{MAX_PARTICLES_PER_EMITTER, WORKGROUP_SIZE};
use crate::context::FeatureSetup;
use crate::error::Result;
use crate::shader::{PARTICLES_ORDER_WGSL, validate_wgsl};
use engine_render_wgpu::GpuContext;
use glam::{Mat4, Vec3};

/// Largest sort step height, as a power of two.
const MAX_SORT_LEVEL: u32 = MAX_PARTICLES_PER_EMITTER.trailing_zeros();

/// The draw list of one pool.
pub(super) struct DrawList {
    params: wgpu::Buffer,
    /// `[key, slot]` pairs; the first `instance_count` are live.
    pub entries: wgpu::Buffer,
    /// Arguments of the indirect draw.
    pub args: wgpu::Buffer,
    bind: wgpu::BindGroup,
    capacity: u32,
}

/// Binds the whole of `buffer`.
fn bind_entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}

impl DrawList {
    /// Entries the list has room for.
    pub fn entry_count(&self) -> u32 {
        sort_count(self.capacity)
    }

    fn blocks(&self) -> u32 {
        self.capacity.div_ceil(WORKGROUP_SIZE)
    }
}

/// Pipelines of the upkeep passes, shared by all emitters.
pub(super) struct Upkeep {
    layout: wgpu::BindGroupLayout,
    translate: wgpu::ComputePipeline,
    count_live: wgpu::ComputePipeline,
    sum_blocks: wgpu::ComputePipeline,
    compact_live: wgpu::ComputePipeline,
    set_keys: wgpu::ComputePipeline,
    sort_windows: wgpu::ComputePipeline,
    disperse_windows: wgpu::ComputePipeline,
    flip: wgpu::ComputePipeline,
    disperse: wgpu::ComputePipeline,
    /// One `SortStep` per power of two, `step_stride` bytes apart.
    steps: wgpu::BindGroup,
    step_stride: u32,
    /// Whether the adapter executes indirect draws.
    pub indirect: bool,
}

impl Upkeep {
    pub fn new(setup: &FeatureSetup<'_>) -> Result<Self> {
        let device = &setup.gpu.device;
        let source = setup.composer.compose(PARTICLES_ORDER_WGSL)?;
        validate_wgsl(&source)?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("engine particles order"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let compute = wgpu::ShaderStages::COMPUTE;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine particles order"),
            entries: &[
                uniform_entry(0, compute, ORDER_UNIFORM_BYTES, false),
                storage_entry(1, compute, false),
                storage_entry(2, compute, false),
                storage_entry(3, compute, false),
                storage_entry(4, compute, false),
            ],
        });
        let step_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine particles sort step"),
            entries: &[uniform_entry(0, compute, SORT_STEP_BYTES, true)],
        });
        let pipeline_layout = |groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("engine particles order"),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        let list_layout = pipeline_layout(&[Some(&layout)]);
        let sort_layout = pipeline_layout(&[Some(&layout), Some(&step_layout)]);
        let pipeline = |entry: &str, layout: &wgpu::PipelineLayout| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let (steps, step_stride) = sort_step_uniforms(setup.gpu, &step_layout);
        Ok(Self {
            translate: pipeline("translate", &list_layout),
            count_live: pipeline("count_live", &list_layout),
            sum_blocks: pipeline("sum_blocks", &list_layout),
            compact_live: pipeline("compact_live", &list_layout),
            set_keys: pipeline("set_keys", &list_layout),
            sort_windows: pipeline("sort_windows", &list_layout),
            disperse_windows: pipeline("disperse_windows", &list_layout),
            flip: pipeline("flip", &sort_layout),
            disperse: pipeline("disperse", &sort_layout),
            steps,
            step_stride,
            indirect: setup
                .gpu
                .adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION),
            layout,
        })
    }

    /// The empty draw list of the pool `particles` of `capacity` slots.
    pub fn draw_list(&self, gpu: &GpuContext, particles: &wgpu::Buffer, capacity: u32) -> DrawList {
        let device = &gpu.device;
        let buffer = |label: &str, size: u64, usage: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let storage = wgpu::BufferUsages::STORAGE;
        let readable = storage | wgpu::BufferUsages::COPY_SRC;
        let blocks = capacity.div_ceil(WORKGROUP_SIZE);
        let params = buffer(
            "engine particles order",
            ORDER_UNIFORM_BYTES,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let uniform = OrderUniform {
            counts: [capacity, blocks, 0, 0],
            ..Default::default()
        };
        gpu.queue
            .write_buffer(&params, 0, bytemuck::bytes_of(&uniform));
        let entries = buffer(
            "engine particles draw list",
            ENTRY_BYTES * u64::from(sort_count(capacity)),
            readable,
        );
        // INDIRECT usage itself needs the downlevel flag.
        let args_usage = if self.indirect {
            readable | wgpu::BufferUsages::INDIRECT
        } else {
            readable
        };
        let args = buffer("engine particles draw args", DRAW_ARGS_BYTES, args_usage);
        let block_counts = buffer("engine particles blocks", 4 * u64::from(blocks), storage);
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("engine particles order"),
            layout: &self.layout,
            entries: &[
                bind_entry(0, &params),
                bind_entry(1, particles),
                bind_entry(2, &entries),
                bind_entry(3, &args),
                bind_entry(4, &block_counts),
            ],
        });
        DrawList {
            params,
            entries,
            args,
            bind,
            capacity,
        }
    }

    /// Add `shift` to the position of every live particle.
    pub fn translate(
        &self,
        queue: &wgpu::Queue,
        pass: &mut wgpu::ComputePass<'_>,
        list: &DrawList,
        shift: Vec3,
    ) {
        // `shift` is the first field of `OrderUniform`.
        queue.write_buffer(&list.params, 0, bytemuck::bytes_of(&shift.to_array()));
        pass.set_bind_group(0, &list.bind, &[]);
        pass.set_pipeline(&self.translate);
        pass.dispatch_workgroups(list.blocks(), 1, 1);
    }

    /// List the live slots in slot order and write the draw arguments.
    pub fn compact(&self, pass: &mut wgpu::ComputePass<'_>, list: &DrawList) {
        pass.set_bind_group(0, &list.bind, &[]);
        pass.set_pipeline(&self.count_live);
        pass.dispatch_workgroups(list.blocks(), 1, 1);
        pass.set_pipeline(&self.sum_blocks);
        pass.dispatch_workgroups(1, 1, 1);
        pass.set_pipeline(&self.compact_live);
        pass.dispatch_workgroups(list.blocks(), 1, 1);
    }

    /// Sort the draw list back to front for a view. At most `slots` slots of the
    /// pool may be alive.
    pub fn sort(
        &self,
        queue: &wgpu::Queue,
        pass: &mut wgpu::ComputePass<'_>,
        list: &DrawList,
        slots: u32,
        view_from_world: Mat4,
    ) {
        let view_z = view_from_world.row(2).to_array();
        queue.write_buffer(&list.params, VIEW_Z_OFFSET, bytemuck::bytes_of(&view_z));
        let count = sort_count(slots.min(list.capacity));
        pass.set_bind_group(0, &list.bind, &[]);
        pass.set_pipeline(&self.set_keys);
        pass.dispatch_workgroups(count / WORKGROUP_SIZE, 1, 1);
        for step in sort_steps(count) {
            let pipeline = match step {
                SortStep::SortWindows => &self.sort_windows,
                SortStep::DisperseWindows => &self.disperse_windows,
                SortStep::Flip(height) => {
                    self.set_step(pass, height);
                    &self.flip
                }
                SortStep::Disperse(height) => {
                    self.set_step(pass, height);
                    &self.disperse
                }
            };
            pass.set_pipeline(pipeline);
            pass.dispatch_workgroups(step.workgroups(count), 1, 1);
        }
    }

    fn set_step(&self, pass: &mut wgpu::ComputePass<'_>, height: u32) {
        let offset = height.trailing_zeros() * self.step_stride;
        pass.set_bind_group(1, &self.steps, &[offset]);
    }
}

/// A uniform buffer holding `SortStep { height: 2^i }` at `i * stride` bytes for
/// every step height a pool can need, bound with a dynamic offset, and `stride`.
fn sort_step_uniforms(gpu: &GpuContext, layout: &wgpu::BindGroupLayout) -> (wgpu::BindGroup, u32) {
    let alignment = gpu.device.limits().min_uniform_buffer_offset_alignment;
    let stride = alignment.max(SORT_STEP_BYTES as u32);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("engine particles sort steps"),
        size: u64::from(stride) * u64::from(MAX_SORT_LEVEL + 1),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    for level in 0..=MAX_SORT_LEVEL {
        let step = [1u32 << level, 0, 0, 0];
        gpu.queue.write_buffer(
            &buffer,
            u64::from(level * stride),
            bytemuck::bytes_of(&step),
        );
    }
    let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("engine particles sort steps"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset: 0,
                size: wgpu::BufferSize::new(SORT_STEP_BYTES),
            }),
        }],
    });
    (bind, stride)
}
