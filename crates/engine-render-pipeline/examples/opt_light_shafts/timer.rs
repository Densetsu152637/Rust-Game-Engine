use engine_render_pipeline::{BoxResult, GpuContext};
use wgpu::BufferUsages as Usage;

/// Resolve one dispatch at a time so delayed results cannot cross frames.
pub(super) struct Timer {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    staging: wgpu::Buffer,
}

impl Timer {
    pub(super) fn new(device: &wgpu::Device, queries: wgpu::QuerySet) -> Self {
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("shaft replay timestamps"),
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            queries,
            resolve: buffer(Usage::QUERY_RESOLVE | Usage::COPY_SRC),
            staging: buffer(Usage::COPY_DST | Usage::MAP_READ),
        }
    }

    pub(super) fn read(&self, gpu: &GpuContext) -> BoxResult<Option<u64>> {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.resolve_query_set(&self.queries, 0..2, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.staging, 0, 16);
        gpu.queue.submit([encoder.finish()]);
        let slice = self.staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        gpu.wait_idle()?;
        rx.recv()??;
        let ticks: [u64; 2] = bytemuck::pod_read_unaligned(&slice.get_mapped_range()?);
        self.staging.unmap();
        let period = f64::from(gpu.queue.get_timestamp_period());
        Ok(ticks[1]
            .checked_sub(ticks[0])
            .filter(|&ticks| ticks > 0)
            .map(|ticks| (ticks as f64 * period) as u64))
    }
}
