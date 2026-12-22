//! Early-reflection taps of one acoustic voice (section 7.3).
//!
//! Published taps are matched to slots by delay (within [`TAP_MATCH_S`]) so a
//! moving path glides to its new delay at a constant rate over
//! `PARAM_RAMP_FRAMES` (at most 5 % pitch) instead of restarting; unmatched
//! slots fade out and new paths fade in over `PARAM_RAMP_FRAMES`.
//!
//! # Spectral groups
//!
//! Every tap is read from the delay line of one of [`EARLY_GROUPS`] groups, and
//! each group's input is the voice's band split mixed with its own band gains
//! (one shared `BandFilter` per voice, so a group costs a gain mix and a delay
//! line, not a filter). Taps are assigned to groups
//! by spectral tilt (high-band over low-band energy, ranked, equal counts per
//! group), and each group's filter takes the energy-weighted mean shape of its
//! taps. With one group this is the single averaged early filter; with two,
//! dull (absorbing or distant) and bright (hard, near) reflections keep their
//! own colour. A tap whose group changes is faded out of the old slot and in
//! on a new one, so regrouping never switches a slot's filter mid-signal.

use super::{
    BLOCK,
    band::{self, BandDesign},
    delay::DelayLine,
    hrtf::{self, EAR_GAIN, HeadModel, Shadow},
    normalize,
    ramp::{BandRamp, DirRamp, Ramp},
    sanitize,
};
use crate::acoustic::{
    BANDS, MAX_REFLECTION_TAPS, PARAM_RAMP_FRAMES, ReflectionTap, SpatialRenderer,
};

/// Tap slots per voice: published taps plus as many fading out.
const TAP_SLOTS: usize = 2 * MAX_REFLECTION_TAPS;
const _: () = assert!(MAX_REFLECTION_TAPS <= 256, "tap indices are u8");
/// Spectral groups, each with its own early filter and delay line.
pub(crate) const EARLY_GROUPS: usize = 2;
/// Tap delays glide at most this many samples per sample (5 % pitch).
const TAP_SLEW: f64 = 0.05;
/// A new tap delay is reached at a constant rate over this many frames (or
/// faster when the slew limit allows less), so a path that keeps moving glides
/// smoothly instead of stepping once per update (zipper modulation).
const TAP_GLIDE_FRAMES: f64 = PARAM_RAMP_FRAMES as f64;
/// Taps whose delays differ by less than this are treated as the same path.
const TAP_MATCH_S: f64 = 0.000_5;
const FRONT: [f64; 3] = [0.0, 0.0, -1.0];

/// One ear of a spatialised path.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ear {
    pub(crate) itd: Ramp,
    pub(crate) shadow: Shadow,
    /// Last input sample of a tap's head-shadow numerator.
    prev: f32,
}

impl Ear {
    pub(crate) fn new() -> Self {
        Self {
            itd: Ramp::new(0.0),
            shadow: Shadow::new((1.0, 0.0)),
            prev: 0.0,
        }
    }
}

/// Equal-power pan targets for direction `dir`, ramped over `frames`.
pub(crate) fn set_pan(pan: &mut [Ramp; 2], dir: [f64; 3], frames: usize) {
    let p = dir[0].clamp(-1.0, 1.0);
    pan[0].set(((1.0 - p) / 2.0).sqrt() as f32, frames);
    pan[1].set(((1.0 + p) / 2.0).sqrt() as f32, frames);
}

/// Binaural ITD and head-shadow targets for direction `dir`.
pub(crate) fn set_ears(ears: &mut [Ear; 2], head: &HeadModel, dir: [f64; 3], frames: usize) {
    for (e, ear) in ears.iter_mut().enumerate() {
        let theta = hrtf::incidence(dir, e);
        ear.itd.set(head.ear_delay(theta), frames);
        ear.shadow.set(head.shadow(theta), frames);
    }
}

#[derive(Clone, Copy, Debug)]
struct Tap {
    live: bool,
    fresh: bool,
    matched: bool,
    group: usize,
    delay: f64,
    target_delay: f64,
    /// Delay change per sample while gliding to `target_delay`.
    step: f64,
    amp: f32,
    gain: Ramp,
    dir: DirRamp,
    pan: [Ramp; 2],
    ears: [Ear; 2],
}

impl Tap {
    /// Advances a gliding delay sample by sample and writes each sample's read
    /// position (`base + delay`) to `pos`.
    fn glide(&mut self, base: &[f64], pos: &mut [f64]) {
        let gliding = self.delay != self.target_delay;
        for (p, b) in pos.iter_mut().zip(base) {
            if gliding {
                let remaining = self.target_delay - self.delay;
                if remaining.abs() <= self.step.abs() || self.step == 0.0 {
                    self.delay = self.target_delay;
                } else {
                    self.delay += self.step;
                }
            }
            *p = b + self.delay;
        }
    }

    fn idle() -> Self {
        Self {
            live: false,
            fresh: false,
            matched: false,
            group: 0,
            delay: 0.0,
            target_delay: 0.0,
            step: 0.0,
            amp: 0.0,
            gain: Ramp::new(0.0),
            dir: DirRamp::new(FRONT),
            pan: [Ramp::new(0.0); 2],
            ears: [Ear::new(); 2],
        }
    }
}

/// Band gains and delay line of one spectral group.
struct Group {
    line: DelayLine,
    lanes: BandRamp,
    shape: [f32; BANDS],
}

/// Per-mix-call targets of a voice's taps.
pub(crate) struct TapTargets {
    pub(crate) renderer: SpatialRenderer,
    /// Voice gain times bus gain, zero when the voice is out of range.
    pub(crate) gain: f32,
    /// Frames of this mix call.
    pub(crate) frames: usize,
    /// Parameter ramp in frames (0 on a fresh voice).
    pub(crate) ramp: usize,
    /// Restarts the spatialiser ramps.
    pub(crate) fresh: bool,
}

/// Read-only parameters of one tap render call.
pub(crate) struct TapBlock<'a> {
    pub(crate) renderer: SpatialRenderer,
    /// Head-shadow coefficient of the head model.
    pub(crate) a1: f32,
    /// The voice delay and every ramp are constant across the block.
    pub(crate) steady: bool,
    /// The voice delay moves linearly across the block.
    pub(crate) linear: bool,
    /// Voice delay at the first and last sample, and at block start.
    pub(crate) first: f64,
    pub(crate) last: f64,
    pub(crate) d0: f64,
    /// Per-sample read position shared by every tap (delay plus block age).
    pub(crate) base: &'a [f64],
}

/// The tap slots and spectral groups of one voice.
pub(crate) struct TapBank {
    taps: [Tap; TAP_SLOTS],
    groups: [Group; EARLY_GROUPS],
    /// Shared head-shadow pole state per ear (binaural).
    pole: [f32; 2],
}

/// High-band over low-band energy, the grouping key.
fn tilt(gains: &[f32; BANDS]) -> f32 {
    let half = BANDS / 2;
    let energy = |g: &[f32]| g.iter().map(|v| v * v).sum::<f32>();
    (energy(&gains[half..]) + 1e-12) / (energy(&gains[..half]) + 1e-12)
}

impl TapBank {
    /// Allocates the group delay lines on the control thread.
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            taps: [Tap::idle(); TAP_SLOTS],
            groups: std::array::from_fn(|_| Group {
                line: DelayLine::new(capacity),
                lanes: BandRamp::new([0.0; BANDS]),
                shape: [1.0; BANDS],
            }),
            pole: [0.0; 2],
        }
    }

    /// Longest current tap delay in samples (0 without taps).
    pub(crate) fn longest_delay(&self) -> f64 {
        self.taps
            .iter()
            .filter(|t| t.live)
            .map(|t| t.delay)
            .fold(0.0, f64::max)
    }

    /// Fades every tap out (neutral propagation).
    pub(crate) fn silence(&mut self) {
        self.taps
            .iter_mut()
            .filter(|t| t.live)
            .for_each(|t| t.amp = 0.0);
    }

    /// Adopts published taps: groups them, matches them to slots and sets the
    /// group shapes.
    pub(crate) fn apply(&mut self, taps: &[ReflectionTap], rate: u32) {
        let ramp = PARAM_RAMP_FRAMES;
        for tap in &mut self.taps {
            tap.matched = false;
        }
        let fs = f64::from(rate);
        let window = TAP_MATCH_S * fs;
        let taps = &taps[..taps.len().min(MAX_REFLECTION_TAPS)];
        // Stack arrays only: this runs on the audio thread when a frame is
        // adopted.
        let mut gains = [[0.0f32; BANDS]; MAX_REFLECTION_TAPS];
        for (g, t) in gains.iter_mut().zip(taps) {
            *g = t.gains.map(|v| sanitize(v, 0.0, 16.0));
        }
        let gains = &gains[..taps.len()];
        let mut groups = [0u8; MAX_REFLECTION_TAPS];
        group_by_tilt(gains, &mut groups[..taps.len()]);
        let mut energy = [[0.0f64; BANDS]; EARLY_GROUPS];
        let mut total = [0.0f64; EARLY_GROUPS];
        for (k, t) in taps.iter().enumerate() {
            let (gains, group) = (gains[k], usize::from(groups[k]));
            let amp = (gains.iter().map(|g| g * g).sum::<f32>() / BANDS as f32).sqrt();
            let delay = f64::from(sanitize(t.delay_s, 0.0, 10.0)) * fs;
            let dir = normalize(t.direction.map(f64::from)).unwrap_or(FRONT);
            for b in 0..BANDS {
                energy[group][b] += f64::from(gains[b] * gains[b]);
            }
            total[group] += f64::from(amp * amp);
            let matched = self
                .taps
                .iter_mut()
                .filter(|s| s.live && !s.matched && (s.target_delay - delay).abs() <= window)
                .min_by(|a, b| {
                    (a.target_delay - delay)
                        .abs()
                        .total_cmp(&(b.target_delay - delay).abs())
                });
            if let Some(slot) = matched {
                slot.matched = true;
                if slot.group == group {
                    slot.target_delay = delay;
                    slot.step =
                        ((delay - slot.delay) / TAP_GLIDE_FRAMES).clamp(-TAP_SLEW, TAP_SLEW);
                    slot.amp = amp;
                    slot.dir.set(dir, ramp);
                    continue;
                }
                // Regrouped: fade this slot out and start the path afresh.
                slot.amp = 0.0;
            }
            let slot = self.free_slot();
            self.taps[slot] = Tap {
                live: true,
                fresh: true,
                matched: true,
                group,
                delay,
                target_delay: delay,
                amp,
                dir: DirRamp::new(dir),
                ..Tap::idle()
            };
        }
        for tap in self.taps.iter_mut().filter(|t| t.live && !t.matched) {
            tap.amp = 0.0;
        }
        for (g, group) in self.groups.iter_mut().enumerate() {
            group.shape = if total[g] > 0.0 {
                energy[g].map(|e| (e / total[g]).sqrt() as f32)
            } else {
                [1.0; BANDS]
            };
        }
    }

    /// A free slot, else the quietest unmatched one.
    fn free_slot(&self) -> usize {
        match self.taps.iter().position(|s| !s.live) {
            Some(i) => i,
            None => self
                .taps
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.matched)
                .min_by(|a, b| a.1.gain.value().total_cmp(&b.1.gain.value()))
                .map_or(0, |(i, _)| i),
        }
    }

    /// Per-mix-call targets: group filter shapes, tap gains and spatialisation.
    pub(crate) fn prepare(&mut self, design: &BandDesign, head: &HeadModel, to: &TapTargets) {
        let &TapTargets {
            renderer,
            gain,
            frames,
            ramp,
            fresh,
        } = to;
        for group in &mut self.groups {
            group.lanes.set(design.lanes(group.shape), ramp);
        }
        for tap in self.taps.iter_mut().filter(|t| t.live) {
            let tdir = tap.dir.at(frames);
            tap.dir.advance(frames);
            let spread = if tap.fresh || fresh { 0 } else { frames };
            let gain_ramp = if tap.fresh {
                PARAM_RAMP_FRAMES
            } else {
                ramp.max(1)
            };
            match renderer {
                SpatialRenderer::StereoPan => set_pan(&mut tap.pan, tdir, spread),
                SpatialRenderer::Binaural => set_ears(&mut tap.ears, head, tdir, spread),
            }
            tap.gain.set(tap.amp * gain, gain_ramp);
            tap.fresh = false;
        }
    }

    /// Mixes the voice's band split `rows` into each group's delay line
    /// (silence for groups without live taps, so every line stays aligned with
    /// the voice's other lines).
    pub(crate) fn push(&mut self, rows: &[[f32; BANDS]]) {
        let n = rows.len();
        for (g, group) in self.groups.iter_mut().enumerate() {
            let mut buf = [0.0f32; BLOCK];
            if self.taps.iter().any(|t| t.live && t.group == g) {
                band::mix(rows, &mut buf[..n], &mut group.lanes);
            }
            for s in &buf[..n] {
                group.line.push(*s);
            }
        }
    }

    /// Runs the shared head-shadow pole over each ear's summed tap numerators
    /// and adds the result to `vout`.
    fn run_poles(&mut self, a1: f32, acc: &mut [[f32; BLOCK]; 2], vout: &mut [[f32; 2]]) {
        let n = vout.len();
        for (e, sum) in acc.iter_mut().enumerate() {
            hrtf::run_pole(a1, &mut self.pole[e], &mut sum[..n]);
            for (o, s) in vout.iter_mut().zip(&sum[..n]) {
                o[e] += s * EAR_GAIN;
            }
        }
    }

    /// Renders every live tap of the block into `vout`.
    pub(crate) fn render(&mut self, block: &TapBlock<'_>, vout: &mut [[f32; 2]]) {
        let n = vout.len();
        let mut scratch = Scratch {
            tmp: [0.0; BLOCK],
            gains: [0.0; BLOCK],
            pos: [0.0; BLOCK],
            itd: [0.0; BLOCK],
        };
        // Binaural: per ear, the sum of every tap's gained shadow numerator.
        let mut acc = [[0.0f32; BLOCK]; 2];
        let (taps, groups) = (&mut self.taps, &self.groups);
        for tap in taps.iter_mut().filter(|t| t.live) {
            let line = &groups[tap.group].line;
            let gliding = tap.delay != tap.target_delay;
            let fixed = block.steady && !gliding && tap.gain.settled();
            if !fixed {
                tap.glide(block.base, &mut scratch.pos[..n]);
            }
            let gain_settled = tap.gain.settled();
            let g = tap.gain.value();
            if !gain_settled {
                tap.gain.fill(&mut scratch.gains[..n]);
            }
            let read = TapRead {
                block,
                n,
                line,
                fixed,
                gliding,
                ramped: !gain_settled,
                gain: g,
            };
            match block.renderer {
                SpatialRenderer::StereoPan => render_pan_tap(tap, &read, &mut scratch, vout),
                SpatialRenderer::Binaural => render_ear_tap(tap, &read, &mut scratch, &mut acc),
            }
            if tap.gain.settled() && tap.gain.value() == 0.0 && tap.amp == 0.0 {
                tap.live = false;
            }
        }
        if block.renderer == SpatialRenderer::Binaural {
            self.run_poles(block.a1, &mut acc, vout);
        }
    }
}

/// Scratch buffers shared by the taps of one block.
struct Scratch {
    tmp: [f32; BLOCK],
    gains: [f32; BLOCK],
    pos: [f64; BLOCK],
    itd: [f32; BLOCK],
}

/// How one tap reads its group line in this block.
struct TapRead<'a, 'b> {
    block: &'a TapBlock<'b>,
    /// Frames in this block.
    n: usize,
    line: &'a DelayLine,
    /// The read delay is constant across the block.
    fixed: bool,
    gliding: bool,
    /// The tap gain is ramping (`Scratch::gains` holds it).
    ramped: bool,
    /// The tap gain when settled.
    gain: f32,
}

/// Reads one tap and pans it into `vout`.
fn render_pan_tap(
    tap: &mut Tap,
    read: &TapRead<'_, '_>,
    scratch: &mut Scratch,
    vout: &mut [[f32; 2]],
) {
    let n = read.n;
    let pan_settled = tap.pan[0].settled() && tap.pan[1].settled();
    if read.fixed {
        read.line
            .read_linear_block(read.block.d0 + tap.delay, &mut scratch.tmp[..n]);
    } else if read.block.linear && !read.gliding {
        let (a, b) = (read.block.first + tap.delay, read.block.last + tap.delay);
        read.line.read_sweep(a, b, false, &mut scratch.tmp[..n]);
    } else {
        scratch.tmp[..n]
            .iter_mut()
            .zip(&scratch.pos[..n])
            .for_each(|(t, p)| *t = read.line.read_linear(*p));
    }
    if !read.ramped && pan_settled {
        let (l, r) = (
            tap.pan[0].value() * read.gain,
            tap.pan[1].value() * read.gain,
        );
        for (o, s) in vout.iter_mut().zip(&scratch.tmp[..n]) {
            o[0] += s * l;
            o[1] += s * r;
        }
    } else {
        if !read.ramped {
            scratch.gains[..n].fill(read.gain);
        }
        for i in 0..n {
            let s = scratch.tmp[i] * scratch.gains[i];
            vout[i][0] += s * tap.pan[0].next();
            vout[i][1] += s * tap.pan[1].next();
        }
    }
}

/// Reads one tap for both ears and adds its shadow numerators to `acc`.
fn render_ear_tap(
    tap: &mut Tap,
    read: &TapRead<'_, '_>,
    scratch: &mut Scratch,
    acc: &mut [[f32; BLOCK]; 2],
) {
    let n = read.n;
    for (e, ear) in tap.ears.iter_mut().enumerate() {
        let ear_fixed = ear.itd.settled();
        if read.fixed && ear_fixed {
            let d = read.block.d0 + tap.delay + f64::from(ear.itd.value());
            read.line.read_linear_block(d, &mut scratch.tmp[..n]);
        } else if ear_fixed {
            let offset = f64::from(ear.itd.value());
            if read.block.linear && !read.gliding {
                let (a, b) = (
                    read.block.first + tap.delay + offset,
                    read.block.last + tap.delay + offset,
                );
                read.line.read_sweep(a, b, false, &mut scratch.tmp[..n]);
            } else {
                for i in 0..n {
                    scratch.tmp[i] = read.line.read_linear(scratch.pos[i] + offset);
                }
            }
        } else {
            if read.fixed {
                for (i, p) in scratch.pos[..n].iter_mut().enumerate() {
                    *p = read.block.base[i] + tap.delay;
                }
            }
            ear.itd.fill(&mut scratch.itd[..n]);
            for i in 0..n {
                scratch.tmp[i] = read
                    .line
                    .read_linear(scratch.pos[i] + f64::from(scratch.itd[i]));
            }
        }
        let ramped = read.ramped.then_some(&scratch.gains[..n]);
        ear.shadow.add_numerator(
            &scratch.tmp[..n],
            &mut ear.prev,
            ramped,
            read.gain,
            &mut acc[e][..n],
        );
    }
}

/// Group of each tap: ranked by tilt (ties by index), equal counts per group.
/// Writes each tap's group to `groups` (`groups.len() == gains.len() <=
/// MAX_REFLECTION_TAPS`) without allocating.
fn group_by_tilt(gains: &[[f32; BANDS]], groups: &mut [u8]) {
    let n = gains.len().min(groups.len());
    let mut order = [0u8; MAX_REFLECTION_TAPS];
    for (i, o) in order.iter_mut().enumerate().take(n) {
        *o = i as u8;
    }
    let order = &mut order[..n];
    order.sort_unstable_by(|a, b| {
        tilt(&gains[usize::from(*a)])
            .total_cmp(&tilt(&gains[usize::from(*b)]))
            .then(a.cmp(b))
    });
    for (rank, &k) in order.iter().enumerate() {
        groups[usize::from(k)] = (rank * EARLY_GROUPS / n.max(1)) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taps_are_grouped_by_tilt_in_equal_counts() {
        let dull = [1.0, 1.0, 0.9, 0.8, 0.5, 0.3, 0.2, 0.1];
        let bright = [0.5; BANDS];
        let mut groups = [9u8; 4];
        group_by_tilt(&[bright, dull, bright, dull], &mut groups);
        assert_eq!(groups, [1, 0, 1, 0]);
        let mut one = [9u8; 1];
        group_by_tilt(&[dull], &mut one);
        assert_eq!(one, [0]);
        group_by_tilt(&[], &mut []);
    }
}
