//! Optional measurements spanning clears and all shadow tile draws.

use super::{ScenePipeline, ShadowWork, ViewId};
use crate::GpuContext;
use crate::error::{Context, Error, Result};

impl ScenePipeline {
    /// Request shadow-stage timestamps. Returns whether the device supports
    /// both timestamp queries and encoder writes. Disabled by default.
    pub fn set_shadow_timing(&mut self, enabled: bool) -> bool {
        let supported = self.gpu.device.features().contains(
            wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS,
        );
        self.shadow_timing = enabled && supported;
        supported
    }

    /// Block for the last submitted shadow stage on this view, in nanoseconds.
    /// Returns None if unavailable or already consumed.
    ///
    /// # Errors
    ///
    /// Returns an error on device or readback failure.
    pub fn take_shadow_gpu_ns(&mut self, view: ViewId) -> Result<Option<u64>> {
        let Some(timer) = self
            .views
            .get_mut(&view)
            .and_then(|state| state.shadow_work.timer.as_mut())
            .filter(|timer| timer.ready)
        else {
            return Ok(None);
        };
        timer.ready = false;
        let buffer = &timer.readback;
        let slice = buffer.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.gpu.wait_idle().map_err(Error::external)?;
        receiver
            .recv()
            .context("shadow timestamps were not mapped")?
            .context("mapping shadow timestamps")?;
        let timestamps = slice
            .get_mapped_range()
            .map(|mapped| bytemuck::pod_read_unaligned::<[u64; 2]>(&mapped));
        buffer.unmap();
        let [start, end] = timestamps.map_err(|error| Error::Readback {
            what: "shadow timestamps",
            error,
        })?;
        let period = f64::from(self.gpu.queue.get_timestamp_period());
        Ok(end
            .checked_sub(start)
            .map(|ticks| (ticks as f64 * period) as u64))
    }
}

impl ShadowWork {
    pub(in crate::pipeline) fn profile(&mut self, gpu: &GpuContext, enabled: bool) {
        if enabled {
            self.timer.get_or_insert_with(|| Timer::new(&gpu.device));
        } else {
            self.timer = None;
        }
    }

    pub(in crate::pipeline) fn finish(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(timer) = &self.timer {
            encoder.write_timestamp(&timer.queries, 1);
            encoder.resolve_query_set(&timer.queries, 0..2, &timer.resolve, 0);
            encoder.copy_buffer_to_buffer(&timer.resolve, 0, &timer.readback, 0, 16);
        }
    }
}

pub(super) struct Timer {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
    pub(super) ready: bool,
}

impl Timer {
    fn new(device: &wgpu::Device) -> Self {
        let label = Some("engine shadow timestamps");
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label,
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label,
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            }),
            resolve: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            readback: buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ),
            ready: false,
        }
    }

    pub(super) fn begin(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.write_timestamp(&self.queries, 0);
    }
}
