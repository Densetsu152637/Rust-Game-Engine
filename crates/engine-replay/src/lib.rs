//! CPU wall times and caller-supplied counters for seeded workload comparisons.
//! Use as a development dependency. See the replay example for a complete run.
#![deny(missing_docs)]

use serde::Serialize;
use std::time::Instant;

/// Settings held fixed across all runs.
#[derive(Debug, Serialize)]
pub struct Conditions {
    /// Fixture name including workload-specific switches.
    pub workload: String,
    /// Generator seed.
    pub seed: u64,
    /// Width and height in pixels, both zero for headless work.
    pub resolution: [u32; 2],
    /// Deterministic camera or listener path.
    pub camera: String,
    /// CPU or adapter model if known.
    pub device: Option<String>,
    /// GPU driver when applicable.
    pub driver: Option<String>,
    /// Operating system.
    pub os: &'static str,
    /// Target architecture.
    pub arch: &'static str,
    /// Whether debug assertions are enabled.
    pub debug_assertions: bool,
}

impl Conditions {
    /// Record the host target and fixture. Supply device and driver when known.
    pub fn new(workload: &str, seed: u64, resolution: [u32; 2], camera: &str) -> Self {
        Self {
            workload: workload.into(),
            seed,
            resolution,
            camera: camera.into(),
            device: None,
            driver: None,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            debug_assertions: cfg!(debug_assertions),
        }
    }
}

/// Which implementation to initialize for a fresh run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Variant {
    /// Reference implementation.
    Baseline,
    /// Implementation being evaluated.
    Candidate,
}

/// One frame's result. Leave unobserved counters as None (JSON null).
#[derive(Debug, Default, Serialize)]
pub struct Sample {
    /// Deterministic digest of the validated state or image.
    pub state: u64,
    /// Simulation wall time.
    pub simulation_ns: Option<u64>,
    /// Extraction wall time.
    pub extraction_ns: Option<u64>,
    /// Command encoding wall time.
    pub encoding_ns: Option<u64>,
    /// Timestamp-query duration for this frame only.
    pub gpu_ns: Option<u64>,
    /// Audio processing wall time.
    pub audio_ns: Option<u64>,
    /// Number of allocations.
    pub allocations: Option<u64>,
    /// Bytes uploaded.
    pub upload_bytes: Option<u64>,
    /// Work units defined by the fixture.
    pub work: Option<u64>,
    /// Resident memory sample.
    pub resident_bytes: Option<u64>,
    /// GPU memory sample.
    pub gpu_bytes: Option<u64>,
}

/// A measured frame.
#[derive(Debug, Serialize)]
pub struct Frame {
    /// CPU wall time around the entire frame callback, including waits.
    pub cpu_ns: u64,
    /// Fixture counters for the same frame.
    pub sample: Sample,
}

/// One repetition with nearest-rank CPU percentiles.
#[derive(Debug, Serialize)]
pub struct Run {
    /// Implementation measured.
    pub variant: Variant,
    /// Frames in replay order.
    pub frames: Vec<Frame>,
    /// Number of measured frames.
    pub count: usize,
    /// Median CPU wall time.
    pub median_ns: u64,
    /// 95th percentile CPU wall time.
    pub p95_ns: u64,
    /// 99th percentile CPU wall time.
    pub p99_ns: u64,
    /// Peak sampled resident memory if observed throughout.
    pub peak_resident_bytes: Option<u64>,
    /// Peak sampled GPU memory if observed throughout.
    pub peak_gpu_bytes: Option<u64>,
}

fn summarize(variant: Variant, frames: Vec<Frame>) -> Run {
    let mut times: Vec<_> = frames.iter().map(|frame| frame.cpu_ns).collect();
    times.sort_unstable();
    let rank = |percent: usize| times[(percent * times.len()).div_ceil(100) - 1];
    let peak = |read: fn(&Sample) -> Option<u64>| {
        frames
            .iter()
            .try_fold(0, |max, frame| Some(max.max(read(&frame.sample)?)))
    };
    Run {
        variant,
        count: frames.len(),
        median_ns: rank(50),
        p95_ns: rank(95),
        p99_ns: rank(99),
        peak_resident_bytes: peak(|sample| sample.resident_bytes),
        peak_gpu_bytes: peak(|sample| sample.gpu_bytes),
        frames,
    }
}

/// Inclusive minimum and maximum across repetitions.
#[derive(Debug, Serialize)]
pub struct Ranges {
    /// Range of run medians.
    pub median_ns: [u64; 2],
    /// Range of run p95s.
    pub p95_ns: [u64; 2],
    /// Range of run p99s.
    pub p99_ns: [u64; 2],
}

fn ranges(runs: &[Run], variant: Variant) -> Ranges {
    let range = |read: fn(&Run) -> u64| {
        runs.iter()
            .filter(|run| run.variant == variant)
            .map(read)
            .fold([u64::MAX, 0], |[lo, hi], x| [lo.min(x), hi.max(x)])
    };
    Ranges {
        median_ns: range(|run| run.median_ns),
        p95_ns: range(|run| run.p95_ns),
        p99_ns: range(|run| run.p99_ns),
    }
}

/// A comparison that passed the per-frame correctness check.
#[derive(Debug, Serialize)]
pub struct Report {
    /// Common host and workload settings.
    pub conditions: Conditions,
    /// Ten measured runs in execution order.
    pub runs: Vec<Run>,
    /// Reference variation.
    pub baseline: Ranges,
    /// Candidate variation.
    pub candidate: Ranges,
}

impl Report {
    /// Serialize the complete comparison or return the JSON encoder error.
    pub fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }
}

/// Warm each variant once, then alternate five measured runs each.
/// `reset` recreates the same initial state and returns a zero-based frame callback.
///
/// # Errors
/// Rejects counts outside 1..=10,000 or a divergence from the first baseline
/// replay at any frame, including warmup.
pub fn compare<F>(
    conditions: Conditions,
    frames: usize,
    mut reset: impl FnMut(Variant) -> F,
) -> Result<Report, String>
where
    F: FnMut(usize) -> Sample,
{
    if !(1..=10_000).contains(&frames) {
        return Err("expected 1 to 10000 frames per run".into());
    }
    let mut reference = Vec::with_capacity(frames);
    let mut runs = Vec::with_capacity(10);
    for round in 0..=5 {
        for variant in [Variant::Baseline, Variant::Candidate] {
            let mut step = reset(variant);
            let mut samples = Vec::with_capacity(frames);
            for index in 0..frames {
                let start = Instant::now();
                let sample = std::hint::black_box(step(index));
                let cpu_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
                if round == 0 && variant == Variant::Baseline {
                    reference.push(sample.state);
                } else if reference.get(index) != Some(&sample.state) {
                    return Err(format!(
                        "{variant:?} round {round} diverged at frame {index}"
                    ));
                }
                samples.push(Frame { cpu_ns, sample });
            }
            if round != 0 {
                runs.push(summarize(variant, samples));
            }
        }
    }
    Ok(Report {
        conditions,
        baseline: ranges(&runs, Variant::Baseline),
        candidate: ranges(&runs, Variant::Candidate),
        runs,
    })
}
