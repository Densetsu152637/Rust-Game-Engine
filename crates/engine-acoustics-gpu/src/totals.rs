//! Integer accumulation of GPU trace readbacks into per-job histograms.

use crate::error;
use crate::kernel::{
    ENERGY_SCALE, FLAG_NONFINITE, FLAG_SATURATED, LENGTH_SCALE, Piece, STATS_WORDS,
};
use engine_acoustics::{BANDS, BackendError, EnergyHistogram, EnergyJob, TraceSettings};

fn read_u64(words: &[u32], index: usize) -> u64 {
    u64::from(words[index]) | (u64::from(words[index + 1]) << 32)
}

/// Integer accumulators of one job across its pieces. Integer sums make the
/// result independent of how the job was split.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct JobTotals {
    bins: Vec<[u64; BANDS]>,
    escaped: [u64; BANDS],
    pub(crate) segments: u64,
    free_paths: u64,
    free_length: u64,
    aborted: u64,
}

impl JobTotals {
    pub(crate) fn new(bins: usize) -> Self {
        Self {
            bins: vec![[0; BANDS]; bins],
            ..Default::default()
        }
    }

    /// The histogram of a job none of whose rays can hit anything (empty
    /// world): every ray escapes with its full energy on its first segment, as
    /// on the CPU.
    pub fn all_escaped(job: &EnergyJob, settings: &TraceSettings) -> EnergyHistogram {
        EnergyHistogram {
            bin_s: settings.bin_s,
            bins: vec![[0.0; BANDS]; settings.bins as usize],
            rays: job.rays,
            escaped: 1.0,
            aborted: 0,
            mean_free_path_m: 0.0,
        }
    }

    pub(crate) fn finish(&self, job: &EnergyJob, settings: &TraceSettings) -> EnergyHistogram {
        let escaped = self
            .escaped
            .iter()
            .map(|&v| v as f64 / ENERGY_SCALE)
            .sum::<f64>()
            / BANDS as f64;
        EnergyHistogram {
            bin_s: settings.bin_s,
            bins: self
                .bins
                .iter()
                .map(|b| b.map(|v| (v as f64 / ENERGY_SCALE) as f32))
                .collect(),
            rays: job.rays,
            escaped: escaped as f32,
            aborted: self.aborted.min(u64::from(u32::MAX)) as u32,
            mean_free_path_m: if self.free_paths > 0 {
                (self.free_length as f64 / LENGTH_SCALE / self.free_paths as f64) as f32
            } else {
                0.0
            },
        }
    }
}

/// Adds a completed dispatch readback to the totals of its pieces' jobs.
pub(crate) fn accumulate(
    bytes: &[u8],
    settings: &TraceSettings,
    pieces: &[Piece],
    totals: &mut [JobTotals],
) -> Result<(), BackendError> {
    let words: &[u32] = bytemuck::try_cast_slice(bytes)
        .map_err(|_| error::failed("GPU readback has the wrong size"))?;
    let bins = settings.bins as usize;
    let histogram_words = pieces.len() * bins * BANDS * 2;
    if words.len() != histogram_words + pieces.len() * STATS_WORDS {
        return Err(error::failed("GPU readback has the wrong size"));
    }
    let (histogram, stats) = words.split_at(histogram_words);
    for (p, piece) in pieces.iter().enumerate() {
        let s = &stats[p * STATS_WORDS..(p + 1) * STATS_WORDS];
        if s[1] & FLAG_SATURATED != 0 {
            return Err(error::failed(format!(
                "job {}: histogram fixed-point accumulator saturated",
                piece.job
            )));
        }
        if s[1] & FLAG_NONFINITE != 0 {
            return Err(error::failed(format!(
                "job {}: non-finite energy on the GPU",
                piece.job
            )));
        }
        let total = &mut totals[piece.job];
        total.aborted += u64::from(s[0]);
        total.segments += read_u64(s, 2);
        total.free_paths += read_u64(s, 4);
        total.free_length += read_u64(s, 6);
        for (b, escaped) in total.escaped.iter_mut().enumerate() {
            *escaped += read_u64(s, 8 + 2 * b);
        }
        let base = p * bins * BANDS * 2;
        for (bin, cell) in total.bins.iter_mut().enumerate() {
            for (band, value) in cell.iter_mut().enumerate() {
                *value += read_u64(histogram, base + (bin * BANDS + band) * 2);
            }
        }
    }
    Ok(())
}
