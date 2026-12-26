//! Bracket the particle stage using portable pass-boundary timestamp writes.

use engine_render_pipeline::*;

#[derive(Clone)]
pub(super) struct Timer {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
}

enum Marker {
    Start(Timer),
    End(Timer),
}

impl PipelineFeature for Marker {
    fn descriptor(&self) -> FeatureDescriptor {
        match self {
            Self::Start(_) => FeatureDescriptor::new("replay.start", Stage::Transparent)
                .after(names::TRANSPARENT)
                .before(names::PARTICLES),
            Self::End(_) => {
                FeatureDescriptor::new("replay.end", Stage::Transparent).after(names::PARTICLES)
            }
        }
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let (timer, start, end) = match self {
            Self::Start(t) => (t, None, Some(0)),
            Self::End(t) => (t, Some(1), None),
        };
        let encoder = &mut *ctx.encoder;
        drop(encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("particle timer"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: &timer.queries,
                beginning_of_pass_write_index: start,
                end_of_pass_write_index: end,
            }),
        }));
        if start.is_some() {
            encoder.resolve_query_set(&timer.queries, 0..2, &timer.resolve, 0);
            encoder.copy_buffer_to_buffer(&timer.resolve, 0, &timer.readback, 0, 16);
        }
        Ok(())
    }
}

impl Timer {
    pub(super) fn install(
        gpu: &GpuContext,
        pipeline: &mut ScenePipeline,
    ) -> BoxResult<Option<Self>> {
        let device = &gpu.device;
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return Ok(None);
        }
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("particle timing"),
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        let timer = Self {
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("particle timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            }),
            resolve: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            readback: buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST),
        };
        pipeline.register(Marker::Start(timer.clone()))?;
        pipeline.register(Marker::End(timer.clone()))?;
        Ok(Some(timer))
    }

    pub(super) fn nanoseconds(&self, gpu: &GpuContext) -> BoxResult<u64> {
        let slice = self.readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        gpu.wait_idle()?;
        rx.recv()??;
        let ticks = {
            let bytes = slice.get_mapped_range()?;
            bytemuck::pod_read_unaligned::<[u64; 2]>(&bytes)
        };
        self.readback.unmap();
        let delta = ticks[1].checked_sub(ticks[0]).ok_or("invalid timestamps")?;
        Ok((delta as f64 * f64::from(gpu.queue.get_timestamp_period())) as u64)
    }
}
