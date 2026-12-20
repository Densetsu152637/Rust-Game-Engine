//! Octave-band gain filter (`BandFilter` in the design, section 5.4.2).
//!
//! The signal is split by a binary Linkwitz-Riley (LR4) crossover tree at the
//! band edges [`BAND_EDGES_HZ`]: first at the middle edge, then each half at its
//! own middle edge, and so on for `log2(BANDS)` levels. Every band output also
//! passes the crossover allpass of each edge that is not on its own path, so
//! all band outputs share one phase response. At every frequency each band
//! output is therefore the common allpass times a real, non-negative weight
//! `w_j(f)`, and the weights sum to one. The output is `sum_j g'_j * band_j`, so
//! at a band centre `c_b` the magnitude is exactly `sum_j W[b][j] g'_j`. The
//! lane gains `g'` are obtained from the requested gains through the
//! precomputed inverse of `W`, which makes the requested gain exact at the
//! centres (up to rounding) even when adjacent bands differ strongly. Gains are
//! applied after all filtering, so a linear gain ramp reaches the output
//! unfiltered (click-free steps).
//!
//! The tree is built for any power-of-two [`BANDS`] and runs as a sequence of
//! structure-of-arrays state-variable stages whose width doubles per level: level `l`
//! duplicates each of its `2^l` signals, splits the pair into low and high
//! (two identical sections, LR4), then applies to each half the allpasses of
//! the crossovers inside its sibling half. Applying an allpass once to a group
//! instead of once per band keeps the cost at `4 + 6 + 8 + 4 + 16 = 38`
//! lane-sections per sample for eight bands (instead of 80 for per-band
//! paths); the last level leaves the lanes in band order.
//!
//! Bands whose centre lies above 0.45 x the sample rate are not solved for, and
//! a crossover at or above 0.45 x the sample rate is removed (for example the
//! 5.66 kHz edge at 8 kHz output), leaving its upper band empty.

use super::{flush, ramp::BandRamp};
use crate::acoustic::{BAND_CENTERS_HZ, BAND_EDGES_HZ, BANDS};
use std::f64::consts::{FRAC_1_SQRT_2, PI};

const _: () = assert!(BANDS.is_power_of_two() && BANDS >= 2);
/// Levels of the crossover tree.
const DEPTH: usize = BANDS.trailing_zeros() as usize;
/// Allpass corrections per band (edges not on the band's own path).
const ALLPASSES: usize = BANDS - 1 - DEPTH;
/// Biquad stages per band path: two per tree level (LR4) plus the allpasses.
const STAGES: usize = 2 * DEPTH + ALLPASSES;
/// Runtime stages: per level two split sections plus the sibling allpasses
/// (`2^(DEPTH - l - 1) - 1` at level `l`), which also sums to [`STAGES`].
const RUN_STAGES: usize = STAGES;

#[derive(Clone, Copy, Debug)]
struct Coef {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Coef {
    const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };
    const ZERO: Self = Self {
        b0: 0.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };
    /// RBJ cookbook section with Q = 1/sqrt(2) (Butterworth) and a0 normalised.
    fn rbj(kind: Kind, fc: f64, fs: f64) -> Self {
        let w0 = 2.0 * PI * fc / fs;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let (b0, b1, b2) = match kind {
            Kind::Low => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0),
            Kind::High => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0),
            Kind::All => (1.0 - alpha, -2.0 * cos, 1.0 + alpha),
        };
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
        }
    }
    /// Complex response at `w` radians per sample.
    fn response(&self, w: f64) -> C64 {
        let z1 = C64::polar(-w);
        let z2 = C64::polar(-2.0 * w);
        let num = C64::real(self.b0) + z1.scale(self.b1) + z2.scale(self.b2);
        let den = C64::real(1.0) + z1.scale(self.a1) + z2.scale(self.a2);
        num.div(den)
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Low,
    High,
    All,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct C64 {
    pub(crate) re: f64,
    pub(crate) im: f64,
}
impl C64 {
    fn real(re: f64) -> Self {
        Self { re, im: 0.0 }
    }
    fn polar(angle: f64) -> Self {
        Self {
            re: angle.cos(),
            im: angle.sin(),
        }
    }
    fn scale(self, s: f64) -> Self {
        Self {
            re: self.re * s,
            im: self.im * s,
        }
    }
    fn mul(self, o: Self) -> Self {
        Self {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }
    fn div(self, o: Self) -> Self {
        let d = o.re * o.re + o.im * o.im;
        Self {
            re: (self.re * o.re + self.im * o.im) / d,
            im: (self.im * o.re - self.re * o.im) / d,
        }
    }
    fn norm(self) -> f64 {
        self.re.hypot(self.im)
    }
    fn arg(self) -> f64 {
        self.im.atan2(self.re)
    }
}
impl std::ops::Add for C64 {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self {
            re: self.re + o.re,
            im: self.im + o.im,
        }
    }
}

/// One runtime section: a trapezoidal state-variable filter (Simper) with
/// `g = tan(pi f / fs)` and damping `k = sqrt(2)`, whose output mixes its input,
/// band-pass and low-pass signals. Low pass `(0, 0, 1)`, high pass `(1, -k,
/// -1)` and allpass `(1, -2k, 0)` have exactly the transfer functions of the
/// RBJ Butterworth sections the analysis uses, but stay well conditioned in
/// `f32` at low cut-offs, where a direct-form biquad loses about 0.1 % of its
/// DC gain to coefficient and state rounding.
#[derive(Clone, Copy, Debug)]
struct Svf {
    a1: f64,
    a2: f64,
    a3: f64,
    m0: f64,
    m1: f64,
    m2: f64,
}

impl Svf {
    const IDENTITY: Self = Self {
        a1: 0.0,
        a2: 0.0,
        a3: 0.0,
        m0: 1.0,
        m1: 0.0,
        m2: 0.0,
    };
    const ZERO: Self = Self {
        a1: 0.0,
        a2: 0.0,
        a3: 0.0,
        m0: 0.0,
        m1: 0.0,
        m2: 0.0,
    };
    fn new(kind: Kind, fc: f64, fs: f64) -> Self {
        let g = (PI * fc / fs).tan();
        let k = std::f64::consts::SQRT_2;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let (m0, m1, m2) = match kind {
            Kind::Low => (0.0, 0.0, 1.0),
            Kind::High => (1.0, -k, -1.0),
            Kind::All => (1.0, -2.0 * k, 0.0),
        };
        Self {
            a1,
            a2: g * a1,
            a3: g * g * a1,
            m0,
            m1,
            m2,
        }
    }
}

/// Edges below this run as state-variable sections; higher ones as
/// transposed direct-form II biquads (cheaper, and accurate enough there:
/// the biquad's rounding gain grows as `1 / w0^2`, about 0.1 % of DC at 88 Hz
/// but under 0.003 % from 354 Hz).
const SVF_BELOW_HZ: f64 = 120.0;

/// One crossover section in both runtime forms.
#[derive(Clone, Copy, Debug)]
struct Section {
    svf: Svf,
    biquad: Coef,
    low: bool,
}

impl Section {
    const IDENTITY: Self = Self {
        svf: Svf::IDENTITY,
        biquad: Coef::IDENTITY,
        low: false,
    };
    const ZERO: Self = Self {
        svf: Svf::ZERO,
        biquad: Coef::ZERO,
        low: false,
    };
    fn new(kind: Kind, fc: f64, fs: f64) -> Self {
        Self {
            svf: Svf::new(kind, fc, fs),
            biquad: Coef::rbj(kind, fc, fs),
            low: fc < SVF_BELOW_HZ,
        }
    }
}

/// `BANDS` parallel sections (structure-of-arrays coefficients).
#[derive(Clone, Copy, Debug)]
/// The state-variable form uses `a1, a2, a3` and the mix `m0, m1, m2`; the
/// biquad form uses `b0, b1, b2` in `m0, m1, m2` and its denominator in
/// `a1, a2`.
struct Lanes {
    a1: [f32; BANDS],
    a2: [f32; BANDS],
    a3: [f32; BANDS],
    m0: [f32; BANDS],
    m1: [f32; BANDS],
    m2: [f32; BANDS],
}
impl Lanes {
    /// Lanes in state-variable form when `svf`, else biquad form.
    fn new(s: [Section; BANDS], svf: bool) -> Self {
        if svf {
            Self {
                a1: s.map(|c| c.svf.a1 as f32),
                a2: s.map(|c| c.svf.a2 as f32),
                a3: s.map(|c| c.svf.a3 as f32),
                m0: s.map(|c| c.svf.m0 as f32),
                m1: s.map(|c| c.svf.m1 as f32),
                m2: s.map(|c| c.svf.m2 as f32),
            }
        } else {
            Self {
                a1: s.map(|c| c.biquad.a1 as f32),
                a2: s.map(|c| c.biquad.a2 as f32),
                a3: [0.0; BANDS],
                m0: s.map(|c| c.biquad.b0 as f32),
                m1: s.map(|c| c.biquad.b1 as f32),
                m2: s.map(|c| c.biquad.b2 as f32),
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct State {
    ic1: [f32; BANDS],
    ic2: [f32; BANDS],
}
impl Default for State {
    fn default() -> Self {
        Self {
            ic1: [0.0; BANDS],
            ic2: [0.0; BANDS],
        }
    }
}
impl State {
    /// One biquad sample (transposed direct form II) on each of the first `W`
    /// lanes, in place.
    #[inline(always)]
    fn tick_biquad<const W: usize>(&mut self, c: &Lanes, v: &mut [f32; BANDS]) {
        for i in 0..W {
            let x = v[i];
            let y = c.m0[i] * x + self.ic1[i];
            self.ic1[i] = c.m1[i] * x - c.a1[i] * y + self.ic2[i];
            self.ic2[i] = c.m2[i] * x - c.a2[i] * y;
            v[i] = y;
        }
    }
    /// One state-variable sample on each of the first `W` lanes, in place.
    #[inline(always)]
    fn tick<const W: usize>(&mut self, c: &Lanes, v: &mut [f32; BANDS]) {
        for i in 0..W {
            let v0 = v[i];
            let v3 = v0 - self.ic2[i];
            let v1 = c.a1[i] * self.ic1[i] + c.a2[i] * v3;
            let v2 = self.ic2[i] + c.a2[i] * self.ic1[i] + c.a3[i] * v3;
            self.ic1[i] = 2.0 * v1 - self.ic1[i];
            self.ic2[i] = 2.0 * v2 - self.ic2[i];
            v[i] = c.m0[i] * v0 + c.m1[i] * v1 + c.m2[i] * v2;
        }
    }
    fn flush(&mut self) {
        self.ic1
            .iter_mut()
            .chain(self.ic2.iter_mut())
            .for_each(flush);
    }
}

/// Edge index of the crossover that splits band `band`'s group at `level`, and
/// whether the band is on its upper side.
fn split_of(band: usize, level: usize) -> (usize, bool) {
    let group = BANDS >> level;
    let first = band / group * group;
    let half = group / 2;
    (first + half - 1, band - first >= half)
}

/// One runtime stage: coefficients for its first `width` lanes, and whether
/// each signal is duplicated (one tree level down) before it runs.
#[derive(Clone, Copy, Debug)]
struct Stage {
    coefs: Lanes,
    width: usize,
    split: bool,
    /// State-variable form (some lane is below [`SVF_BELOW_HZ`]).
    svf: bool,
}

impl Stage {
    fn new(sections: [Section; BANDS], width: usize, split: bool) -> Self {
        let svf = sections.iter().any(|s| s.low);
        Self {
            coefs: Lanes::new(sections, svf),
            width,
            split,
            svf,
        }
    }
}

/// Runtime stages of the tree for the per-edge `(low, high, allpass)` sections.
fn tree_stages(edges: &[(Section, Section, Section); BANDS - 1]) -> [Stage; RUN_STAGES] {
    let mut stages = [Stage::new([Section::IDENTITY; BANDS], 1, false); RUN_STAGES];
    let mut next = 0;
    for level in 0..DEPTH {
        let width = 2 << level;
        // Lane `g` after the split is group `g` of `BANDS / width` bands.
        let group = BANDS / width;
        let section = std::array::from_fn(|g| {
            if g >= width {
                return Section::IDENTITY;
            }
            let (edge, upper) = split_of(g * group, level);
            if upper { edges[edge].1 } else { edges[edge].0 }
        });
        for k in 0..2 {
            stages[next] = Stage::new(section, width, k == 0);
            next += 1;
        }
        // Each half takes the allpasses of the edges inside its sibling.
        for a in 0..group.saturating_sub(1) {
            let coefs = std::array::from_fn(|g| {
                if g >= width {
                    return Section::IDENTITY;
                }
                let sibling = (g ^ 1) * group;
                edges[sibling + a].2
            });
            stages[next] = Stage::new(coefs, width, false);
            next += 1;
        }
    }
    stages
}

/// Sample-rate dependent coefficients and gain compensation, shared by all
/// filter instances of one mixer.
#[derive(Clone, Debug)]
pub(crate) struct BandDesign {
    /// Runtime stages, in processing order.
    stages: [Stage; RUN_STAGES],
    /// `lane = comp * requested`.
    comp: [[f32; BANDS]; BANDS],
    /// Group delay of the common allpass at each band centre, in samples.
    group_delay: [f64; BANDS],
    paths: [[Coef; STAGES]; BANDS],
}

impl BandDesign {
    pub(crate) fn new(sample_rate: u32) -> Self {
        let fs = f64::from(sample_rate);
        let usable = |f: f64| f < 0.45 * fs;
        // Per edge: (low pass, high pass, allpass); an unusable edge passes
        // everything to its lower side.
        let edges: [(Coef, Coef, Coef); BANDS - 1] = std::array::from_fn(|k| {
            let f = f64::from(BAND_EDGES_HZ[k]);
            if usable(f) {
                (
                    Coef::rbj(Kind::Low, f, fs),
                    Coef::rbj(Kind::High, f, fs),
                    Coef::rbj(Kind::All, f, fs),
                )
            } else {
                (Coef::IDENTITY, Coef::ZERO, Coef::IDENTITY)
            }
        });
        let run_edges = std::array::from_fn(|k| {
            if usable(f64::from(BAND_EDGES_HZ[k])) {
                let f = f64::from(BAND_EDGES_HZ[k]);
                (
                    Section::new(Kind::Low, f, fs),
                    Section::new(Kind::High, f, fs),
                    Section::new(Kind::All, f, fs),
                )
            } else {
                (Section::IDENTITY, Section::ZERO, Section::IDENTITY)
            }
        });
        let paths: [[Coef; STAGES]; BANDS] = std::array::from_fn(|band| {
            let mut path = [Coef::IDENTITY; STAGES];
            let mut on_path = [false; BANDS - 1];
            for level in 0..DEPTH {
                let (edge, upper) = split_of(band, level);
                on_path[edge] = true;
                let (lp, hp, _) = edges[edge];
                let section = if upper { hp } else { lp };
                path[2 * level] = section;
                path[2 * level + 1] = section;
            }
            let others = (0..BANDS - 1).filter(|k| !on_path[*k]);
            for (slot, edge) in path[2 * DEPTH..].iter_mut().zip(others) {
                *slot = edges[edge].2;
            }
            path
        });
        let mut design = Self {
            stages: tree_stages(&run_edges),
            comp: [[0.0; BANDS]; BANDS],
            group_delay: [0.0; BANDS],
            paths,
        };
        let w = |f: f64| 2.0 * PI * f / fs;
        let centres = BAND_CENTERS_HZ.map(f64::from);
        let weights: [[f64; BANDS]; BANDS] =
            std::array::from_fn(|b| std::array::from_fn(|j| design.path(j, w(centres[b])).norm()));
        let included: [bool; BANDS] = centres.map(usable);
        design.comp = compensation(&weights, &included);
        design.group_delay = std::array::from_fn(|b| {
            let d = 1e-4;
            let phase = |x: f64| design.total(x).arg();
            let mut diff = phase(w(centres[b]) + d) - phase(w(centres[b]) - d);
            while diff > PI {
                diff -= 2.0 * PI;
            }
            while diff < -PI {
                diff += 2.0 * PI;
            }
            if usable(centres[b]) {
                -diff / (2.0 * d)
            } else {
                0.0
            }
        });
        design
    }

    fn path(&self, band: usize, w: f64) -> C64 {
        self.paths[band]
            .iter()
            .fold(C64::real(1.0), |acc, c| acc.mul(c.response(w)))
    }
    /// Response with unit lane gains (the shared allpass).
    fn total(&self, w: f64) -> C64 {
        (0..BANDS).fold(C64::real(0.0), |acc, j| acc + self.path(j, w))
    }

    /// Lane gains that realise `requested` at the band centres.
    pub(crate) fn lanes(&self, requested: [f32; BANDS]) -> [f32; BANDS] {
        std::array::from_fn(|i| (0..BANDS).map(|k| self.comp[i][k] * requested[k]).sum())
    }

    /// Group delay of the filter at each band centre, in samples.
    pub(crate) fn group_delay(&self) -> [f64; BANDS] {
        self.group_delay
    }

    /// Magnitude response for `lanes` at `freq` Hz.
    #[cfg(test)]
    pub(crate) fn magnitude(&self, lanes: [f32; BANDS], freq: f64, sample_rate: u32) -> f64 {
        let w = 2.0 * PI * freq / f64::from(sample_rate);
        (0..BANDS)
            .fold(C64::real(0.0), |acc, j| {
                acc + self.path(j, w).scale(f64::from(lanes[j]))
            })
            .norm()
    }
}

/// Solves `W g' = g` for the included bands; excluded bands pass their
/// requested gain through and are moved to the right-hand side.
fn compensation(
    weights: &[[f64; BANDS]; BANDS],
    included: &[bool; BANDS],
) -> [[f32; BANDS]; BANDS] {
    let idx: Vec<usize> = (0..BANDS).filter(|&b| included[b]).collect();
    let mut comp = [[0.0f32; BANDS]; BANDS];
    for k in 0..BANDS {
        let requested: [f64; BANDS] = std::array::from_fn(|b| f64::from(u8::from(b == k)));
        let mut lanes = [0.0f64; BANDS];
        for j in 0..BANDS {
            if !included[j] {
                lanes[j] = requested[j];
            }
        }
        let n = idx.len();
        let mut m = vec![vec![0.0f64; n + 1]; n];
        for (r, &b) in idx.iter().enumerate() {
            for (c, &j) in idx.iter().enumerate() {
                m[r][c] = weights[b][j];
            }
            let excluded: f64 = (0..BANDS)
                .filter(|j| !included[*j])
                .map(|j| weights[b][j] * lanes[j])
                .sum();
            m[r][n] = requested[b] - excluded;
        }
        let solved = solve(&mut m);
        for (c, &j) in idx.iter().enumerate() {
            lanes[j] = solved[c];
        }
        for i in 0..BANDS {
            comp[i][k] = lanes[i] as f32;
        }
    }
    comp
}

/// Gaussian elimination with partial pivoting on an augmented matrix.
fn solve(m: &mut [Vec<f64>]) -> Vec<f64> {
    let n = m.len();
    for col in 0..n {
        let pivot = (col..n)
            .max_by(|a, b| m[*a][col].abs().total_cmp(&m[*b][col].abs()))
            .unwrap_or(col);
        m.swap(col, pivot);
        for row in col + 1..n {
            let f = m[row][col] / m[col][col];
            for c in col..=n {
                m[row][c] -= f * m[col][c];
            }
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let s: f64 = (row + 1..n).map(|c| m[row][c] * x[c]).sum();
        x[row] = (m[row][n] - s) / m[row][row];
    }
    x
}

/// Per-instance filter state.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BandFilter {
    stages: [State; RUN_STAGES],
}

impl BandFilter {
    /// Filters one sample with fixed lane gains (equal to a one-sample
    /// [`Self::split`] followed by the gain sum, without the flush).
    #[cfg(test)]
    pub(crate) fn tick(&mut self, d: &BandDesign, x: f32, lanes: [f32; BANDS]) -> f32 {
        let mut v = [[0.0; BANDS]; 1];
        v[0][0] = x;
        self.run(d, &mut v);
        let mut y = 0.0;
        for i in 0..BANDS {
            y += v[0][i] * lanes[i];
        }
        y
    }

    /// Filters a block in place with ramped lane gains (`io.len() <= BLOCK`).
    /// Results equal [`Self::tick`].
    #[cfg(test)]
    pub(crate) fn process(&mut self, d: &BandDesign, io: &mut [f32], lanes: &mut BandRamp) {
        let mut rows = [[0.0f32; BANDS]; super::BLOCK];
        let n = io.len().min(super::BLOCK);
        self.split(d, &io[..n], &mut rows[..n]);
        mix(&rows[..n], &mut io[..n], lanes);
    }

    /// Splits a block into its band signals, `rows[i][j]` being band `j` of
    /// sample `i` (`rows.len() == input.len()`). Several gain sets can then be
    /// mixed from one split with [`mix`], which is how a voice shares one
    /// filter between its direct path and its reflection groups.
    pub(crate) fn split(&mut self, d: &BandDesign, input: &[f32], rows: &mut [[f32; BANDS]]) {
        for (row, x) in rows.iter_mut().zip(input) {
            *row = [0.0; BANDS];
            row[0] = *x;
        }
        self.run(d, rows);
        self.flush();
    }

    /// Runs the stages over `rows` (input in lane 0) stage by stage: each
    /// stage's lanes are independent recurrences, so one pass over the block
    /// keeps that stage's coefficients in registers and overlaps its lanes
    /// (measured faster than running all stages per sample).
    #[inline(always)]
    fn run(&mut self, d: &BandDesign, rows: &mut [[f32; BANDS]]) {
        for (state, stage) in self.stages.iter_mut().zip(&d.stages) {
            if stage.split {
                for row in rows.iter_mut() {
                    for g in (0..stage.width / 2).rev() {
                        row[2 * g + 1] = row[g];
                        row[2 * g] = row[g];
                    }
                }
            }
            let c = &stage.coefs;
            match (stage.svf, stage.width) {
                (true, 1) => rows.iter_mut().for_each(|r| state.tick::<1>(c, r)),
                (true, 2) => rows.iter_mut().for_each(|r| state.tick::<2>(c, r)),
                (true, 4) => rows.iter_mut().for_each(|r| state.tick::<4>(c, r)),
                (true, 8) => rows.iter_mut().for_each(|r| state.tick::<8>(c, r)),
                (true, _) => rows.iter_mut().for_each(|r| state.tick::<BANDS>(c, r)),
                (false, 1) => rows.iter_mut().for_each(|r| state.tick_biquad::<1>(c, r)),
                (false, 2) => rows.iter_mut().for_each(|r| state.tick_biquad::<2>(c, r)),
                (false, 4) => rows.iter_mut().for_each(|r| state.tick_biquad::<4>(c, r)),
                (false, 8) => rows.iter_mut().for_each(|r| state.tick_biquad::<8>(c, r)),
                (false, _) => rows
                    .iter_mut()
                    .for_each(|r| state.tick_biquad::<BANDS>(c, r)),
            }
        }
    }

    pub(crate) fn flush(&mut self) {
        self.stages.iter_mut().for_each(State::flush);
    }
}

/// Weighted sum of split band signals with ramped lane gains:
/// `out[i] = sum_j rows[i][j] * lanes_j(i)`.
pub(crate) fn mix(rows: &[[f32; BANDS]], out: &mut [f32], lanes: &mut BandRamp) {
    for (x, row) in out.iter_mut().zip(rows) {
        let g = lanes.next();
        let mut y = 0.0;
        for i in 0..BANDS {
            y += row[i] * g[i];
        }
        *x = y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::BLOCK;

    fn db(x: f64) -> f64 {
        20.0 * x.log10()
    }

    #[test]
    fn centre_gains_are_exact_for_strong_steps() {
        for rate in [44_100, 48_000, 96_000] {
            let d = BandDesign::new(rate);
            for g in [
                [1.0; BANDS],
                [1.0, 0.01, 1.0, 0.01, 1.0, 0.01, 1.0, 0.01],
                [0.7, 0.55, 0.45, 0.316, 0.25, 0.174, 0.13, 0.1],
                [0.001, 1.0, 0.5, 0.25, 0.9, 0.05, 0.6, 0.3],
            ] {
                let lanes = d.lanes(g);
                for b in 0..BANDS {
                    let m = d.magnitude(lanes, f64::from(BAND_CENTERS_HZ[b]), rate);
                    assert!(
                        (db(m) - db(f64::from(g[b]))).abs() < 0.01,
                        "{rate} {g:?} band {b}: {}",
                        db(m)
                    );
                }
            }
        }
    }

    #[test]
    fn unity_is_an_allpass() {
        let d = BandDesign::new(48_000);
        let lanes = d.lanes([1.0; BANDS]);
        for f in [20.0, 50.0, 100.0, 300.0, 777.0, 3000.0, 12_000.0, 20_000.0] {
            assert!(db(d.magnitude(lanes, f, 48_000)).abs() < 0.001, "{f}");
        }
    }

    #[test]
    fn low_rates_drop_the_unrepresentable_bands() {
        // At 8 kHz the 5.66 kHz edge is removed and the 4 and 8 kHz centres
        // are not solved for; every lower band stays exact.
        let d = BandDesign::new(8_000);
        let want = [1.0, 0.5, 0.25, 0.9, 0.3, 0.6];
        let mut g = [0.7; BANDS];
        g[..want.len()].copy_from_slice(&want);
        let lanes = d.lanes(g);
        for (b, w) in want.iter().enumerate() {
            let m = d.magnitude(lanes, f64::from(BAND_CENTERS_HZ[b]), 8_000);
            assert!((m - f64::from(*w)).abs() < 1e-3, "band {b}: {m}");
        }
    }

    #[test]
    fn group_delay_is_positive_and_largest_at_low_frequency() {
        let gd = BandDesign::new(48_000).group_delay();
        assert!(gd.iter().all(|g| *g > 0.0), "{gd:?}");
        assert!(gd[0] > gd[BANDS - 1], "{gd:?}");
    }

    #[test]
    fn the_runtime_tree_matches_the_analytic_response() {
        // A unit impulse through the runtime stages with one lane gain at a
        // time must follow that band's analytic path (checked by DFT at a few
        // frequencies after the response has decayed).
        let rate = 48_000;
        let d = BandDesign::new(rate);
        let n = 1 << 15;
        for band in [0, 3, BANDS - 1] {
            let mut lanes = [0.0; BANDS];
            lanes[band] = 1.0;
            let mut f = BandFilter::default();
            let h: Vec<f64> = (0..n)
                .map(|i| f64::from(f.tick(&d, f32::from(u8::from(i == 0)), lanes)))
                .collect();
            for freq in [70.0, 400.0, 3000.0] {
                let w = 2.0 * PI * freq / f64::from(rate);
                let (re, im) = h.iter().enumerate().fold((0.0, 0.0), |(re, im), (k, x)| {
                    (re + x * (w * k as f64).cos(), im - x * (w * k as f64).sin())
                });
                let got = re.hypot(im);
                let want = d.path(band, w).norm();
                assert!(
                    (got - want).abs() < 1e-3,
                    "band {band} {freq} Hz: {got} vs {want}"
                );
            }
        }
    }

    #[test]
    fn block_processing_matches_per_sample_ticks() {
        let d = BandDesign::new(48_000);
        let lanes = d.lanes([0.9, 0.2, 1.0, 0.5, 0.3, 0.8, 0.1, 0.6]);
        let input: Vec<f32> = (0..BLOCK)
            .map(|i| ((i * 7919) % 101) as f32 / 50.0 - 1.0)
            .collect();
        let mut a = BandFilter::default();
        let mut b = BandFilter::default();
        let mut ramp = BandRamp::new(lanes);
        for _ in 0..3 {
            let mut block = input.clone();
            a.process(&d, &mut block, &mut ramp);
            let ticks: Vec<f32> = input.iter().map(|x| b.tick(&d, *x, lanes)).collect();
            b.flush();
            assert_eq!(block, ticks);
        }
    }

    #[test]
    fn the_tree_splits_each_group_at_its_middle_edge() {
        // Level 0 splits all bands at the middle edge; the last level splits
        // adjacent pairs.
        assert_eq!(split_of(0, 0), (BANDS / 2 - 1, false));
        assert_eq!(split_of(BANDS - 1, 0), (BANDS / 2 - 1, true));
        assert_eq!(split_of(0, DEPTH - 1), (0, false));
        assert_eq!(split_of(1, DEPTH - 1), (0, true));
        assert_eq!(split_of(BANDS - 1, DEPTH - 1), (BANDS - 2, true));
    }
}
