use engine_render_pipeline::{BoxResult, GpuContext};

pub(super) struct Timer {
    pub(super) queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    staging: wgpu::Buffer,
}

impl Timer {
    pub(super) fn new(gpu: &GpuContext) -> Option<Self> {
        let device = &gpu.device;
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fluid timestamps"),
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        Some(Self {
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("fluid draw"),
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            }),
            resolve: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            staging: buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ),
        })
    }

    pub(super) fn read(&self, gpu: &GpuContext) -> BoxResult<u64> {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.resolve_query_set(&self.queries, 0..2, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.staging, 0, 16);
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let slice = self.staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        gpu.wait_idle()?;
        rx.recv_timeout(std::time::Duration::from_secs(10))??;
        let data = slice.get_mapped_range()?;
        let start = u64::from_le_bytes(data[..8].try_into()?);
        let end = u64::from_le_bytes(data[8..].try_into()?);
        drop(data);
        self.staging.unmap();
        let ticks = end.checked_sub(start).ok_or("invalid GPU timestamps")?;
        Ok((ticks as f64 * f64::from(gpu.queue.get_timestamp_period())) as u64)
    }
}
