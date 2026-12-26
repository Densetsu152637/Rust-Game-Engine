//! Per-view buffers for the built-in path. Standalone encodes always own
//! their output, since callers can record several before submitting.

use super::{BatchMeta, BatchPlan, META_BYTES};
use crate::GpuInstance;
use crate::error::{Result, ensure};
use engine_render_wgpu::GpuContext;
use wgpu::util::DeviceExt;

#[derive(Default)]
pub(crate) struct VisibilityScratch {
    buffers: Option<IndirectBuffers>,
}

pub(crate) enum InstanceSource<'a> {
    Cpu(&'a [GpuInstance]),
    Resident {
        buffer: &'a wgpu::Buffer,
        count: usize,
        scratch: &'a mut VisibilityScratch,
        allocations: &'a mut u64,
    },
}

impl InstanceSource<'_> {
    pub(super) fn buffers(
        self,
        gpu: &GpuContext,
        input_bytes: u64,
        plan: &BatchPlan,
    ) -> Result<IndirectBuffers> {
        match self {
            Self::Cpu(instances) => {
                let input = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("hiz indirect source instances"),
                    size: input_bytes,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                if !instances.is_empty() {
                    gpu.queue
                        .write_buffer(&input, 0, bytemuck::cast_slice(instances));
                }
                Ok(IndirectBuffers::new(&gpu.device, input, plan))
            }
            Self::Resident {
                buffer,
                scratch,
                allocations,
                ..
            } => {
                ensure!(
                    buffer.size() >= input_bytes,
                    "short resident instance buffer"
                );
                let buffers = scratch.prepare(gpu, buffer, plan, allocations);
                Ok(buffers)
            }
        }
    }
}

impl VisibilityScratch {
    fn prepare(
        &mut self,
        gpu: &GpuContext,
        input: &wgpu::Buffer,
        plan: &BatchPlan,
        allocations: &mut u64,
    ) -> IndirectBuffers {
        // A view submits before its next preparation. Ordered queue writes
        // therefore follow every prior read, even with GPU frames in flight.
        if let Some(buffers) = &mut self.buffers
            && buffers.output.size() >= plan.output_bytes
            && buffers.draw_args.size() >= plan.draw_bytes
            && buffers.indexed_args.size() >= plan.indexed_bytes
            && buffers.metadata.size() >= plan.meta.len() as u64 * META_BYTES
        {
            buffers.input = input.clone();
            if !plan.meta.is_empty() {
                let bytes = bytemuck::cast_slice(&plan.meta);
                gpu.queue.write_buffer(&buffers.metadata, 0, bytes);
            }
            return buffers.clone();
        }
        let buffers = IndirectBuffers::new(&gpu.device, input.clone(), plan);
        *allocations += 4;
        self.buffers = Some(buffers.clone());
        buffers
    }
}

/// The buffers one compaction reads and writes.
#[derive(Clone)]
pub(super) struct IndirectBuffers {
    pub(super) input: wgpu::Buffer,
    pub(super) output: wgpu::Buffer,
    pub(super) draw_args: wgpu::Buffer,
    pub(super) indexed_args: wgpu::Buffer,
    pub(super) metadata: wgpu::Buffer,
}

impl IndirectBuffers {
    fn new(device: &wgpu::Device, input: wgpu::Buffer, plan: &BatchPlan) -> Self {
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hiz indirect compacted instances"),
            size: plan.output_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let draw_args = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hiz draw indirect args"),
            size: plan.draw_bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let indexed_args = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hiz draw indexed indirect args"),
            size: plan.indexed_bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let empty = [BatchMeta {
            first: 0,
            count: 0,
            output_base: 0,
            draw_count: 0,
        }];
        let metas: &[BatchMeta] = if plan.meta.is_empty() {
            &empty
        } else {
            &plan.meta
        };
        let metadata = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("hiz indirect batch metadata"),
            contents: bytemuck::cast_slice(metas),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });
        Self {
            input,
            output,
            draw_args,
            indexed_args,
            metadata,
        }
    }
}
