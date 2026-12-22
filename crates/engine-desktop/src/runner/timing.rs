//! Frame timing of the windowed runner: where each presented frame's time went,
//! written as JSON when the run ends. Off unless [`FRAME_TIMING_ENV_VAR`] names a
//! file; every hook is then one `Option` check, with no clock read and no GPU query.
//! The file and how to use it are described in `docs/profiling.md`.
use crate::{
    DeviceFeatureRequest, GpuRenderer, GpuRequirements, WindowSurface,
    present_timing::gpu_timer_features, window::Swapchain,
};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    collections::VecDeque,
    fs::File,
    io::{BufWriter, Write},
    path::PathBuf,
    time::{Duration, Instant},
};

mod summary;
#[cfg(test)]
mod tests;

use summary::Summary;

/// Environment variable naming the JSON file a windowed run writes its frame timing
/// to. Unset or blank turns frame timing off.
const FRAME_TIMING_ENV_VAR: &str = "ENGINE_FRAME_TIMING";
/// Schema number of the written file.
const SCHEMA: u32 = 2;
/// Most frames kept; older ones are dropped and counted.
const CAPACITY: usize = 65_536;
/// Frames left out of the summaries: shader compilation, uploads and the window
/// being shown.
const WARMUP_FRAMES: u64 = 120;

/// The runner's timing hooks. With timing off each one does nothing.
#[derive(Default)]
pub(super) struct FrameTiming {
    active: Option<Box<Active>>,
}

/// Timing switched on: the recorder and where its report goes.
struct Active {
    path: PathBuf,
    file: File,
    recorder: Recorder,
}

impl FrameTiming {
    /// Timing as [`FRAME_TIMING_ENV_VAR`] asks for. Creates (truncating) the file at
    /// once, so an unusable path fails before the run instead of after it.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be created.
    pub(super) fn from_environment() -> Result<Self> {
        match std::env::var_os(FRAME_TIMING_ENV_VAR) {
            Some(path) if !path.to_string_lossy().trim().is_empty() => Self::to_file(path.into()),
            _ => Ok(Self::default()),
        }
    }

    fn to_file(path: PathBuf) -> Result<Self> {
        let file = File::create(&path).with_context(|| {
            format!(
                "creating the {FRAME_TIMING_ENV_VAR} file {}",
                path.display()
            )
        })?;
        Ok(Self {
            active: Some(Box::new(Active {
                path,
                file,
                recorder: Recorder::new(CAPACITY),
            })),
        })
    }

    /// Whether frames are timed.
    pub(super) fn is_on(&self) -> bool {
        self.active.is_some()
    }

    /// Ask for the timestamp features of the GPU times; an adapter without them still
    /// runs, and its frames have no GPU time.
    ///
    /// # Errors
    ///
    /// Returns an error if `requirements` cannot take another request.
    pub(super) fn request_features(&self, requirements: &mut GpuRequirements) -> Result<()> {
        if self.is_on() {
            requirements.request(
                DeviceFeatureRequest::new("engine-desktop frame timing")
                    .prefer(gpu_timer_features()),
            )?;
        }
        Ok(())
    }

    /// Time the presents of `host`.
    pub(super) fn attach(&self, host: &mut WindowSurface) {
        if self.is_on() {
            host.swapchain.enable_timing(&host.renderer.gpu);
        }
    }

    /// The start of a phase.
    pub(super) fn clock(&self) -> Option<Instant> {
        self.active.as_ref().map(|_| Instant::now())
    }

    /// A redraw begins: forget the phases of one that presented nothing.
    pub(super) fn begin_redraw(&mut self) {
        if let Some(active) = &mut self.active {
            active.recorder.current = FrameSample::default();
            active.recorder.tick_wait = Duration::ZERO;
        }
    }

    /// The main thread waited for the render thread since `started`. Call it inside the tick
    /// that waited: [`Self::ticked`] leaves the wait out of the simulation time.
    pub(super) fn waited(&mut self, started: Option<Instant>) {
        if let (Some(active), Some(started)) = (&mut self.active, started) {
            active.recorder.waited(started.elapsed());
        }
    }

    /// A frame goes to the render thread; its index names its GPU time.
    pub(super) fn sent(&mut self) -> Option<u64> {
        self.active.as_mut().map(|active| active.recorder.sent())
    }

    /// The render thread returned the frame of [`Self::sent`]; `None` when it did not show
    /// it. The redraw in progress keeps its phases.
    pub(super) fn returned(&mut self, sample: Option<PresentSample>) {
        if let Some(active) = &mut self.active {
            active.recorder.returned(sample);
        }
    }

    /// One fixed tick finished.
    pub(super) fn ticked(&mut self, started: Option<Instant>) {
        if let (Some(active), Some(started)) = (&mut self.active, started) {
            active.recorder.ticked(started.elapsed());
        }
    }

    /// One extraction (sprites after a tick, or the whole scene) finished.
    pub(super) fn extracted(&mut self, started: Option<Instant>) {
        if let (Some(active), Some(started)) = (&mut self.active, started) {
            active.recorder.extracted(started.elapsed());
        }
    }

    /// A key or button press reached the runner.
    pub(super) fn input_arrived(&mut self) {
        if let Some(active) = &mut self.active {
            active.recorder.input.arrived(Instant::now());
        }
    }

    /// A tick read the input, including every press that arrived before it.
    pub(super) fn input_sampled(&mut self) {
        if let Some(active) = &mut self.active {
            active.recorder.input.sampled();
        }
    }

    /// Presentation begins; pass the result to [`Self::end_present`].
    pub(super) fn begin_present(&mut self, host: &mut WindowSurface) -> Option<Instant> {
        let active = self.active.as_ref()?;
        if let Some(timing) = host.swapchain.timing_mut() {
            timing.begin_frame(active.recorder.presented);
        }
        Some(Instant::now())
    }

    /// Presentation returned. Records the frame when it was `shown`, and collects the
    /// GPU times of earlier frames that arrived since.
    pub(super) fn end_present(
        &mut self,
        started: Option<Instant>,
        host: &mut WindowSurface,
        shown: bool,
    ) {
        let (Some(active), Some(started)) = (&mut self.active, started) else {
            return;
        };
        let finished = Instant::now();
        let recorder = &mut active.recorder;
        if !shown {
            recorder.skipped();
            return;
        }
        let Some(timing) = host.swapchain.timing_mut() else {
            return;
        };
        recorder.presented(started, finished, timing.acquire());
        if let Some(gpu) = &mut timing.gpu {
            gpu.drain(|frame, elapsed| recorder.gpu_finished(frame, elapsed));
        }
    }

    /// Nothing was presented (occluded, suspended or resumed): the next frame's
    /// interval and input latency would span the gap, so they are not measured.
    pub(super) fn skipped(&mut self) {
        if let Some(active) = &mut self.active {
            active.recorder.skipped();
        }
    }

    /// Write the report and turn timing off. Call after waiting for the GPU, which
    /// completes the outstanding GPU times. `end` is `None` when no window was created or
    /// its render thread is lost.
    ///
    /// # Errors
    ///
    /// Returns an error if writing the file fails.
    pub(super) fn finish(&mut self, end: Option<PresentEnd>) -> Result<()> {
        let Some(active) = self.active.take() else {
            return Ok(());
        };
        let Active {
            path,
            file,
            mut recorder,
        } = *active;
        let context = end.map(|end| {
            for (frame, elapsed) in end.gpu {
                recorder.gpu_finished(frame, elapsed);
            }
            end.context
        });
        write_report(BufWriter::new(file), &recorder.report(context))
            .with_context(|| format!("writing the {FRAME_TIMING_ENV_VAR} file {}", path.display()))
    }
}

/// One shown present, measured by the thread that made it.
pub(super) struct PresentSample {
    pub(super) started: Instant,
    pub(super) finished: Instant,
    /// The part of it that blocked acquiring the swapchain image.
    pub(super) acquire: Duration,
    /// GPU times in nanoseconds of earlier frames that arrived since the last sample.
    pub(super) gpu: Vec<(u64, u64)>,
}

/// What the presenting thread knows at the end of a run, after waiting for the GPU.
pub(super) struct PresentEnd {
    context: RunContext,
    /// The last GPU times, by frame index.
    gpu: Vec<(u64, u64)>,
}

impl PresentEnd {
    pub(super) fn of(renderer: &GpuRenderer, swapchain: &mut Swapchain) -> Self {
        let timer = swapchain
            .timing_mut()
            .and_then(|timing| timing.gpu.as_mut());
        let gpu_timestamps = timer.is_some();
        let mut gpu = Vec::new();
        if let Some(timer) = timer {
            timer.drain(|frame, elapsed| gpu.push((frame, elapsed)));
        }
        Self {
            context: RunContext::new(renderer, swapchain, gpu_timestamps),
            gpu,
        }
    }
}

fn write_report(mut writer: impl Write, report: &Report<'_>) -> Result<()> {
    serde_json::to_writer(&mut writer, report)?;
    writer.flush()?;
    Ok(())
}

/// Where the time of one presented frame went, in nanoseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
struct FrameSample {
    /// Zero-based index of the presented frame.
    frame: u64,
    /// Fixed ticks run before it.
    ticks: u32,
    /// CPU time of those ticks, without `sync_wait_ns`.
    simulation_ns: u64,
    /// Time the main thread waited for the render thread to finish the previous frame;
    /// zero without pipelining.
    sync_wait_ns: u64,
    /// CPU time of the sprite and scene extraction, with interpolation.
    extraction_ns: u64,
    /// CPU time of `present_scene` without `acquire_wait_ns`.
    present_cpu_ns: u64,
    /// Time `present_scene` blocked acquiring the swapchain image.
    acquire_wait_ns: u64,
    /// GPU time from the frame's start to the end of its drawing, with any idle time
    /// in between: an upper bound of the GPU work. `None` when it was not measured.
    gpu_span_ns: Option<u64>,
    /// Time since the previous frame's present returned; `None` after a gap.
    frame_ns: Option<u64>,
    /// Time from the first press this frame is the first to show until its present
    /// returned; `None` for a frame without a new press.
    input_to_present_ns: Option<u64>,
}

/// Follows a press from its arrival to the tick that reads it.
#[derive(Default)]
struct InputLatency {
    /// The earliest press no tick has read.
    arrived: Option<Instant>,
    /// The earliest press a tick has read and no frame has shown.
    sampled: Option<Instant>,
}

impl InputLatency {
    fn arrived(&mut self, at: Instant) {
        self.arrived = self.arrived.or(Some(at));
    }

    fn sampled(&mut self) {
        let arrived = self.arrived.take();
        self.sampled = self.sampled.or(arrived);
    }
}

/// Collects the samples of a run.
struct Recorder {
    capacity: usize,
    /// The newest frames, with consecutive indices.
    samples: VecDeque<FrameSample>,
    /// The redraw in progress.
    current: FrameSample,
    /// Frames presented, which is also the next frame's index.
    presented: u64,
    last_present: Option<Instant>,
    input: InputLatency,
    /// The part of `current.sync_wait_ns` inside the tick in progress.
    tick_wait: Duration,
    /// The frame the render thread has, and the press it is the first to show.
    in_flight: Option<(FrameSample, Option<Instant>)>,
    /// [`Self::skipped`] was called while a frame was in flight.
    gap_after_return: bool,
    /// Frames went through a render thread.
    pipelined: bool,
}

impl Recorder {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            samples: VecDeque::with_capacity(capacity),
            current: FrameSample::default(),
            presented: 0,
            last_present: None,
            input: InputLatency::default(),
            tick_wait: Duration::ZERO,
            in_flight: None,
            gap_after_return: false,
            pipelined: false,
        }
    }

    fn ticked(&mut self, elapsed: Duration) {
        let waited = std::mem::take(&mut self.tick_wait);
        self.current.ticks += 1;
        self.current.simulation_ns += nanos(elapsed.saturating_sub(waited));
    }

    fn waited(&mut self, elapsed: Duration) {
        self.current.sync_wait_ns += nanos(elapsed);
        self.tick_wait += elapsed;
    }

    /// Set the redraw's phases aside until [`Self::returned`]; the frame's index.
    fn sent(&mut self) -> u64 {
        self.pipelined = true;
        let sample = std::mem::take(&mut self.current);
        self.in_flight = Some((sample, self.input.sampled.take()));
        self.presented
    }

    fn returned(&mut self, sample: Option<PresentSample>) {
        let Some((phases, input)) = self.in_flight.take() else {
            return;
        };
        let gap = std::mem::take(&mut self.gap_after_return);
        let Some(sample) = sample else {
            self.gap();
            return;
        };
        self.record(
            phases,
            input,
            sample.started,
            sample.finished,
            sample.acquire,
        );
        for (frame, elapsed) in sample.gpu {
            self.gpu_finished(frame, elapsed);
        }
        if gap {
            self.gap();
        }
    }

    fn extracted(&mut self, elapsed: Duration) {
        self.current.extraction_ns += nanos(elapsed);
    }

    fn presented(&mut self, started: Instant, finished: Instant, acquire: Duration) {
        let phases = std::mem::take(&mut self.current);
        let input = self.input.sampled.take();
        self.record(phases, input, started, finished, acquire);
    }

    /// Complete `sample`, whose redraw phases are set, with its present.
    fn record(
        &mut self,
        mut sample: FrameSample,
        input: Option<Instant>,
        started: Instant,
        finished: Instant,
        acquire: Duration,
    ) {
        sample.frame = self.presented;
        sample.acquire_wait_ns = nanos(acquire);
        sample.present_cpu_ns = nanos((finished - started).saturating_sub(acquire));
        sample.frame_ns = self.last_present.map(|last| nanos(finished - last));
        sample.input_to_present_ns = input.map(|at| nanos(finished - at));
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        self.presented += 1;
        self.last_present = Some(finished);
    }

    fn skipped(&mut self) {
        self.current = FrameSample::default();
        self.gap_after_return = self.in_flight.is_some();
        self.gap();
    }

    /// No frame interval and no input latency may span this moment.
    fn gap(&mut self) {
        self.last_present = None;
        self.input = InputLatency::default();
    }

    /// Set the GPU time of `frame`, unless its sample was already dropped.
    fn gpu_finished(&mut self, frame: u64, elapsed_ns: u64) {
        let index = self
            .samples
            .front()
            .and_then(|oldest| frame.checked_sub(oldest.frame))
            .and_then(|index| usize::try_from(index).ok());
        if let Some(sample) = index.and_then(|index| self.samples.get_mut(index)) {
            sample.gpu_span_ns = Some(elapsed_ns);
        }
    }

    fn report(&self, context: Option<RunContext>) -> Report<'_> {
        let measured = || {
            self.samples
                .iter()
                .filter(|sample| sample.frame >= WARMUP_FRAMES)
        };
        Report {
            schema: SCHEMA,
            debug_assertions: cfg!(debug_assertions),
            pipelined: self.pipelined,
            context,
            warmup_frames: WARMUP_FRAMES,
            frames_presented: self.presented,
            frames_dropped: self.presented - self.samples.len() as u64,
            all_frames: Summary::of(measured()),
            frames_with_ticks: Summary::of(measured().filter(|sample| sample.ticks > 0)),
            frames: &self.samples,
        }
    }
}

/// What the numbers were measured on, as it was when the run ended.
#[derive(Debug, Serialize)]
struct RunContext {
    adapter: String,
    driver: String,
    backend: String,
    /// HLSL compiler of a DX12 device, with the reason when it is FXC.
    dx12_shader_compiler: Option<String>,
    present_mode: String,
    /// Window size in physical pixels.
    window: [u32; 2],
    /// Whether the device could time the GPU.
    gpu_timestamps: bool,
}

impl RunContext {
    fn new(renderer: &GpuRenderer, swapchain: &Swapchain, gpu_timestamps: bool) -> Self {
        let adapter = renderer.gpu.adapter.get_info();
        let target = renderer.target_info();
        Self {
            adapter: adapter.name,
            driver: format!("{} {}", adapter.driver, adapter.driver_info),
            backend: format!("{:?}", adapter.backend),
            dx12_shader_compiler: renderer.gpu.dx12_compiler().map(ToString::to_string),
            present_mode: format!("{:?}", swapchain.present_mode()),
            window: [target.width, target.height],
            gpu_timestamps,
        }
    }
}

/// The written file.
#[derive(Serialize)]
struct Report<'a> {
    schema: u32,
    /// A build with debug assertions, whose numbers are not a baseline.
    debug_assertions: bool,
    /// The frames were presented by a render thread.
    pipelined: bool,
    /// `None` when the run ended before it had a window.
    context: Option<RunContext>,
    /// Leading frames the summaries leave out.
    warmup_frames: u64,
    frames_presented: u64,
    /// Oldest frames missing from `frames`.
    frames_dropped: u64,
    all_frames: Summary,
    frames_with_ticks: Summary,
    frames: &'a VecDeque<FrameSample>,
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}
