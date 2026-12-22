//! Measurements only the window surface can take while it presents a frame: how
//! long acquiring the swapchain image blocked, and the frame's GPU span from
//! timestamp queries. Nothing here exists unless frame timing is on
//! (`runner/timing.rs`): [`crate::WindowSurface`] then holds a [`PresentTiming`].

use crate::GpuContext;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

/// Frames whose timestamps may wait for the GPU at once. A frame that finds its
/// slot still in use gets no GPU time instead of blocking.
const SLOTS: u32 = 8;
/// Bytes of one slot's begin and end timestamps.
const SLOT_BYTES: u64 = 2 * wgpu::QUERY_SIZE as u64;

/// The slot can take a frame.
const FREE: u8 = 0;
/// The slot's readback waits for the GPU.
const PENDING: u8 = 1;
/// The slot's readback buffer is mapped.
const READY: u8 = 2;
/// Mapping failed (a lost device): the slot is never used again.
const FAILED: u8 = 3;

/// The device features [`GpuTimer`] needs, requested as optional.
pub(crate) fn gpu_timer_features() -> wgpu::Features {
    wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
}

/// Per-present measurements of one window surface.
pub(crate) struct PresentTiming {
    /// The frame the next GPU time belongs to.
    frame: u64,
    /// Time the current frame blocked acquiring swapchain images.
    acquire: Duration,
    /// `None` when the device has no timestamp queries.
    pub(crate) gpu: Option<GpuTimer>,
}

impl PresentTiming {
    pub(crate) fn new(gpu: &GpuContext) -> Self {
        Self {
            frame: 0,
            acquire: Duration::ZERO,
            gpu: GpuTimer::new(gpu),
        }
    }

    /// Start measuring the present of `frame`.
    pub(crate) fn begin_frame(&mut self, frame: u64) {
        self.frame = frame;
        self.acquire = Duration::ZERO;
    }

    /// The frame given to the last [`Self::begin_frame`].
    pub(crate) fn frame(&self) -> u64 {
        self.frame
    }

    /// Add one blocking swapchain acquire of the current frame.
    pub(crate) fn add_acquire(&mut self, waited: Duration) {
        self.acquire += waited;
    }

    /// Time the current frame blocked acquiring swapchain images.
    pub(crate) fn acquire(&self) -> Duration {
        self.acquire
    }
}

/// One frame's timestamps on their way back to the CPU.
struct Slot {
    readback: wgpu::Buffer,
    state: Arc<AtomicU8>,
    frame: u64,
}

/// Timestamps written around a frame's submissions. Both are written once the work
/// submitted before them has finished, so earlier frames are not counted. The begin
/// timestamp is submitted before the CPU encodes the frame: a GPU with nothing left to
/// do writes it at once and then waits for the encoder. The span is therefore an upper
/// bound of the frame's GPU work, and close to it only when the GPU is the bottleneck.
pub(crate) struct GpuTimer {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    slots: Vec<Slot>,
    next: usize,
    /// The slot whose begin timestamp was submitted and whose end was not.
    open: Option<usize>,
    /// Nanoseconds per timestamp unit.
    period: f64,
}

impl GpuTimer {
    /// `None` when `gpu` was created without [`gpu_timer_features`].
    fn new(gpu: &GpuContext) -> Option<Self> {
        if !gpu.device.features().contains(gpu_timer_features()) {
            return None;
        }
        let queries = gpu.device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("frame timing"),
            ty: wgpu::QueryType::Timestamp,
            count: 2 * SLOTS,
        });
        let resolve = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame timing resolve"),
            size: u64::from(SLOTS) * wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let slots = (0..SLOTS)
            .map(|_| Slot {
                readback: gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("frame timing readback"),
                    size: SLOT_BYTES,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU8::new(FREE)),
                frame: 0,
            })
            .collect();
        Some(Self {
            queries,
            resolve,
            slots,
            next: 0,
            open: None,
            period: f64::from(gpu.queue.get_timestamp_period()),
        })
    }

    /// Submit the begin timestamp of `frame`. Does nothing while the next slot still
    /// waits for the GPU, which leaves the frame without a GPU time.
    pub(crate) fn begin(&mut self, gpu: &GpuContext, frame: u64) {
        self.open = None;
        let index = self.next;
        let slot = &mut self.slots[index];
        if slot.state.load(Ordering::Acquire) != FREE {
            return;
        }
        slot.frame = frame;
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.write_timestamp(&self.queries, first_query(index));
        gpu.queue.submit([encoder.finish()]);
        self.open = Some(index);
    }

    /// Submit the end timestamp of the frame [`Self::begin`] started and request its
    /// readback, which completes during a later submission or device poll.
    pub(crate) fn end(&mut self, gpu: &GpuContext) {
        let Some(index) = self.open.take() else {
            return;
        };
        let first = first_query(index);
        let offset = index as u64 * wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT;
        let slot = &self.slots[index];
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.write_timestamp(&self.queries, first + 1);
        encoder.resolve_query_set(&self.queries, first..first + 2, &self.resolve, offset);
        encoder.copy_buffer_to_buffer(&self.resolve, offset, &slot.readback, 0, SLOT_BYTES);
        gpu.queue.submit([encoder.finish()]);
        slot.state.store(PENDING, Ordering::Release);
        let state = slot.state.clone();
        slot.readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let outcome = if result.is_ok() { READY } else { FAILED };
                state.store(outcome, Ordering::Release);
            });
        self.next = (index + 1) % self.slots.len();
    }

    /// Hand every finished frame and its GPU time in nanoseconds to `each`, without
    /// waiting for the others.
    pub(crate) fn drain(&mut self, mut each: impl FnMut(u64, u64)) {
        for slot in &self.slots {
            if slot.state.load(Ordering::Acquire) != READY {
                continue;
            }
            let elapsed = slot
                .readback
                .slice(..)
                .get_mapped_range()
                .ok()
                .and_then(|view| elapsed_ns(&view, self.period));
            slot.readback.unmap();
            slot.state.store(FREE, Ordering::Release);
            if let Some(elapsed) = elapsed {
                each(slot.frame, elapsed);
            }
        }
    }
}

/// The begin query of slot `index`; its end query follows.
fn first_query(index: usize) -> u32 {
    index as u32 * 2
}

/// Nanoseconds between the two timestamps in `bytes`; `None` when they are missing
/// or run backwards (a reset GPU clock).
fn elapsed_ns(bytes: &[u8], period: f64) -> Option<u64> {
    let (begin, rest) = bytes.split_first_chunk::<8>()?;
    let end = rest.first_chunk::<8>()?;
    let ticks = u64::from_ne_bytes(*end).checked_sub(u64::from_ne_bytes(*begin))?;
    Some((ticks as f64 * period).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceFeatureRequest, GpuRequirements, WgpuOptions};

    fn timestamps(begin: u64, end: u64) -> Vec<u8> {
        [begin.to_ne_bytes(), end.to_ne_bytes()].concat()
    }

    #[test]
    fn elapsed_time_scales_by_the_timestamp_period() {
        assert_eq!(elapsed_ns(&timestamps(100, 1_100), 1.0), Some(1_000));
        assert_eq!(elapsed_ns(&timestamps(100, 1_100), 2.5), Some(2_500));
    }

    #[test]
    fn backwards_or_missing_timestamps_give_no_time() {
        assert_eq!(elapsed_ns(&timestamps(2, 1), 1.0), None);
        assert_eq!(elapsed_ns(&[0; 12], 1.0), None);
    }

    #[test]
    #[ignore = "requires a real GPU adapter with timestamp queries"]
    fn gpu_times_come_back_for_the_frame_they_were_taken_on() {
        let requirements = GpuRequirements::default()
            .with(DeviceFeatureRequest::new("timing test").require(gpu_timer_features()))
            .unwrap();
        let gpu = GpuContext::headless_with_options(&WgpuOptions {
            requirements,
            ..Default::default()
        })
        .unwrap();
        let mut timer = GpuTimer::new(&gpu).unwrap();
        // More frames than slots, so every slot is reused.
        for frame in 0..u64::from(SLOTS) * 2 {
            timer.begin(&gpu, frame);
            timer.end(&gpu);
            gpu.wait_idle().unwrap();
            let mut finished = Vec::new();
            timer.drain(|frame, _| finished.push(frame));
            assert_eq!(finished, [frame]);
        }
    }

    #[test]
    #[ignore = "requires a real GPU adapter"]
    fn a_device_without_timestamp_queries_has_no_timer() {
        let gpu = GpuContext::headless_with_options(&WgpuOptions::default()).unwrap();
        assert!(GpuTimer::new(&gpu).is_none());
    }
}
