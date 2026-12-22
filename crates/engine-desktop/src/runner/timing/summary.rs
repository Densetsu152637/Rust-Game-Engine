//! Statistics over the recorded frames.
use super::FrameSample;
use serde::Serialize;

/// The distribution of each measurement over a set of frames. A measurement no
/// frame has is `None`.
#[derive(Debug, Serialize)]
pub(super) struct Summary {
    /// Frames summarized.
    frames: usize,
    /// Fixed ticks those frames ran.
    ticks: u64,
    simulation_ms: Option<Stats>,
    sync_wait_ms: Option<Stats>,
    extraction_ms: Option<Stats>,
    present_cpu_ms: Option<Stats>,
    acquire_wait_ms: Option<Stats>,
    gpu_span_ms: Option<Stats>,
    frame_ms: Option<Stats>,
    input_to_present_ms: Option<Stats>,
}

impl Summary {
    pub(super) fn of<'a>(samples: impl Iterator<Item = &'a FrameSample> + Clone) -> Self {
        let stats = |value: fn(&FrameSample) -> Option<u64>| {
            Stats::of(samples.clone().filter_map(value).collect())
        };
        Self {
            frames: samples.clone().count(),
            ticks: samples.clone().map(|sample| u64::from(sample.ticks)).sum(),
            simulation_ms: stats(|sample| Some(sample.simulation_ns)),
            sync_wait_ms: stats(|sample| Some(sample.sync_wait_ns)),
            extraction_ms: stats(|sample| Some(sample.extraction_ns)),
            present_cpu_ms: stats(|sample| Some(sample.present_cpu_ns)),
            acquire_wait_ms: stats(|sample| Some(sample.acquire_wait_ns)),
            gpu_span_ms: stats(|sample| sample.gpu_span_ns),
            frame_ms: stats(|sample| sample.frame_ns),
            input_to_present_ms: stats(|sample| sample.input_to_present_ns),
        }
    }
}

/// Mean, nearest-rank percentiles and maximum, in milliseconds.
#[derive(Debug, PartialEq, Serialize)]
pub(super) struct Stats {
    /// Frames that have the measurement.
    pub(super) count: usize,
    pub(super) mean: f64,
    pub(super) p50: f64,
    pub(super) p95: f64,
    pub(super) p99: f64,
    pub(super) max: f64,
}

impl Stats {
    /// The statistics of `values` nanoseconds; `None` when there are none.
    pub(super) fn of(mut values: Vec<u64>) -> Option<Self> {
        values.sort_unstable();
        let max = *values.last()?;
        let sum: u128 = values.iter().map(|&value| u128::from(value)).sum();
        let percentile = |percent: usize| {
            let rank = (values.len() * percent).div_ceil(100).max(1);
            millis(values[rank - 1])
        };
        Some(Self {
            count: values.len(),
            mean: sum as f64 / values.len() as f64 / 1e6,
            p50: percentile(50),
            p95: percentile(95),
            p99: percentile(99),
            max: millis(max),
        })
    }
}

fn millis(nanos: u64) -> f64 {
    nanos as f64 / 1e6
}
