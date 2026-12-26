//! One device-local slot shared by sequential trace and probe submissions.

use super::{GpuDevice, JobRecord, ProbeSlot, SettingsUniform};
use wgpu::BufferUsages as Usage;
use wgpu::util::DeviceExt;

#[derive(Debug)]
pub(super) struct DispatchBuffers {
    pub settings: wgpu::Buffer,
    pub jobs: wgpu::Buffer,
    pub histogram: wgpu::Buffer,
    pub stats: wgpu::Buffer,
    pub probe: wgpu::Buffer,
    pub readback: wgpu::Buffer,
}

pub(super) enum Payload<'a> {
    Trace {
        records: &'a [JobRecord],
        histogram: u64,
        stats: u64,
    },
    Probe(&'a [ProbeSlot]),
}

#[derive(Debug, Default)]
pub(crate) struct Pool {
    pub enabled: bool,
    pub allocations: u64,
    idle: Option<DispatchBuffers>,
}

impl Pool {
    pub(crate) fn discard(&mut self) {
        self.idle = None;
    }

    pub(super) fn acquire(
        &mut self,
        gpu: &GpuDevice,
        encoder: &mut wgpu::CommandEncoder,
        settings: &SettingsUniform,
        payload: Payload<'_>,
    ) -> DispatchBuffers {
        let (jobs, histogram, stats, probe): (&[u8], _, _, &[u8]) = match payload {
            Payload::Trace {
                records,
                histogram,
                stats,
            } => (bytemuck::cast_slice(records), histogram, stats, &[]),
            Payload::Probe(rays) => (&[], 0, 0, bytemuck::cast_slice(rays)),
        };
        let total = histogram + stats + probe.len() as u64;
        let storage = Usage::STORAGE | Usage::COPY_SRC;
        let previous = self.idle.take();
        let mut allocator = Allocator {
            gpu,
            allocations: &mut self.allocations,
        };
        let old = previous.as_ref();
        let buffers = DispatchBuffers {
            settings: allocator.buffer(
                old.map(|b| &b.settings),
                "acoustics settings",
                size_of_val(settings) as u64,
                Usage::UNIFORM,
                bytemuck::bytes_of(settings),
            ),
            jobs: allocator.buffer(
                old.map(|b| &b.jobs),
                "acoustics jobs",
                jobs.len().max(size_of::<JobRecord>()) as u64,
                storage,
                jobs,
            ),
            histogram: allocator.buffer(
                old.map(|b| &b.histogram),
                "acoustics histogram",
                histogram.max(16),
                storage,
                &[],
            ),
            stats: allocator.buffer(
                old.map(|b| &b.stats),
                "acoustics stats",
                stats.max(64),
                storage,
                &[],
            ),
            probe: allocator.buffer(
                old.map(|b| &b.probe),
                "acoustics probe",
                probe.len().max(size_of::<ProbeSlot>()) as u64,
                storage,
                probe,
            ),
            readback: allocator.buffer(
                old.map(|b| &b.readback),
                "acoustics readback",
                total,
                Usage::MAP_READ,
                &[],
            ),
        };
        // New wgpu buffers start zeroed. Reused atomics need an explicit reset.
        if let Some(old) = old
            && histogram > 0
        {
            if old.histogram.size() >= histogram {
                encoder.clear_buffer(&buffers.histogram, 0, Some(histogram));
            }
            if old.stats.size() >= stats {
                encoder.clear_buffer(&buffers.stats, 0, Some(stats));
            }
        }
        buffers
    }

    pub(super) fn recycle(&mut self, buffers: DispatchBuffers) {
        if self.enabled {
            self.idle = Some(buffers);
        }
    }
}

struct Allocator<'a> {
    gpu: &'a GpuDevice,
    allocations: &'a mut u64,
}

impl Allocator<'_> {
    fn buffer(
        &mut self,
        old: Option<&wgpu::Buffer>,
        label: &str,
        size: u64,
        usage: Usage,
        data: &[u8],
    ) -> wgpu::Buffer {
        if let Some(old) = old.filter(|b| b.size() >= size) {
            if !data.is_empty() {
                self.gpu.queue.write_buffer(old, 0, data);
            }
            return old.clone();
        }
        *self.allocations += 1;
        let usage = usage | Usage::COPY_DST;
        if data.is_empty() {
            self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        } else {
            self.gpu
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: data,
                    usage,
                })
        }
    }
}
