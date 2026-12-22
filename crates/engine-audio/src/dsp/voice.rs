//! Per-voice acoustic rendering (section 7.3).
//!
//! Signal flow per voice (mono source, already resampled by the mixer):
//!
//! ```text
//! mono -+-> raw line --------(delay D)--> reverb send (shared bus)
//!       +-> BandFilter split -+-> gains(direct x distance x air) -> direct line -(D + ear ITD)-> spatializer
//!       |                     +-> gains(group shape) -> group line --(D + tap + ITD)-> per-tap spatializer
//!       +-> hero send (emission time, when the voice owns a convolution slot)
//! ```
//!
//! One band split per voice feeds the direct path and every reflection group
//! (see the `taps` module); only the band gains differ.
//!
//! `D` is the propagation delay. It is solved at emission time from the
//! source velocity, `|L(t) - S(t - D)| = c D`, and ramped linearly to each new
//! target over the position update interval, so constant velocity gives a
//! constant Doppler ratio (`c / (c - v)` for a moving source, `(c + v) / c` for a
//! moving listener). Larger jumps than a 2x pitch change duck the voice for
//! 2 x 128 frames and move the delay while silent.

use super::{
    BLOCK,
    band::{self, BandDesign, BandFilter},
    delay::DelayLine,
    dot,
    hrtf::{self, EAR_GAIN, HeadModel, PINNA_ECHOES, Pinna},
    normalize,
    ramp::{BandRamp, DirRamp, Ramp},
    sanitize,
    taps::{Ear, TapBank, TapBlock, TapTargets, set_ears, set_pan},
};
use crate::acoustic::{
    BANDS, MAX_REFLECTION_TAPS, MixerEnvironment, PARAM_RAMP_FRAMES, SpatialRenderer,
    VoicePropagation,
};
use crate::{Attenuation, SpatialOptions};

/// Minimum read delay (cubic Hermite needs one newer sample).
const BASE: f64 = 1.0;
/// Largest delay change per frame before the voice ducks instead of gliding.
const MAX_SLOPE: f64 = 0.5;
const SNAP_FRAMES: usize = 128;
const FRONT: [f64; 3] = [0.0, 0.0, -1.0];

/// Listener pose for one mix call, in world units.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ListenerFrame {
    pub(crate) position: [f64; 3],
    pub(crate) right: [f64; 3],
    pub(crate) up: [f64; 3],
    pub(crate) forward: [f64; 3],
    /// The listener moved since the previous mix call, `interval` frames apart.
    pub(crate) moved: Option<u64>,
}

impl ListenerFrame {
    /// Listener-frame unit direction (+X right, +Y up, -Z forward) toward `world`.
    fn direction(&self, delta: [f64; 3]) -> [f64; 3] {
        normalize([
            dot(delta, self.right),
            dot(delta, self.up),
            -dot(delta, self.forward),
        ])
        .unwrap_or(FRONT)
    }
}

/// Shared read-only state for preparing voices in one mix call.
pub(crate) struct Context<'a> {
    pub(crate) design: &'a BandDesign,
    pub(crate) head: &'a HeadModel,
    pub(crate) env: &'a MixerEnvironment,
    pub(crate) listener: &'a ListenerFrame,
    pub(crate) rate: u32,
}

/// Where a voice's reverb send goes.
pub(crate) enum Send<'a> {
    /// Shared late field (FDN or listener kernel); taken after the propagation delay.
    Shared(&'a mut [f32]),
    /// The voice's own convolution slot; taken at emission time because the
    /// pair impulse response already contains the propagation time.
    Hero(&'a mut [f32]),
}

/// Acoustic state of one voice. Allocated on the control thread.
pub(crate) struct VoiceDsp {
    raw: DelayLine,
    direct: DelayLine,
    max_delay: f64,
    /// One band split shared by the direct path and the reflection groups.
    filter: BandFilter,
    direct_lanes: BandRamp,
    prop_direct: [f32; BANDS],
    prop_send: f32,
    override_dir: DirRamp,
    override_blend: Ramp,
    taps: TapBank,
    send: Ramp,
    pan: [Ramp; 2],
    ears: [Ear; 2],
    pinna: [Pinna; 2],
    pinna_delays: [Ramp; PINNA_ECHOES],
    renderer: SpatialRenderer,
    started: bool,
    last_pos: [f64; 3],
    velocity: [f64; 3],
    since_move: u64,
    interval: u64,
    delay0: f64,
    delay: f64,
    delay_step: f64,
    delay_left: u64,
    snap_to: Option<f64>,
    duck: Ramp,
    tail: Option<u64>,
    /// Convolution slot owned by this voice, if any.
    pub(crate) hero: Option<usize>,
}

/// How one block reads the voice's delay lines.
struct BlockRead<'a> {
    /// The delay and every voice ramp are constant across the block.
    steady: bool,
    /// The delay moves linearly across the block.
    linear: bool,
    /// Delay at block start.
    d0: f64,
    /// Delay at each sample.
    dly: &'a [f64],
    /// Duck gain at each sample.
    duck: &'a [f32],
}

impl BlockRead<'_> {
    fn first(&self) -> f64 {
        self.dly[0]
    }
    fn last(&self) -> f64 {
        self.dly[self.dly.len() - 1]
    }
}

/// Delay-line age of sample `i` in a block of `n` samples.
fn age(n: usize, i: usize) -> f64 {
    BASE + (n - 1 - i) as f64
}

/// Mixer distance law (identical to the legacy equal-power path).
pub(crate) fn distance_volume(source: &SpatialOptions, distance: f64) -> f64 {
    if source.attenuation == Attenuation::None {
        return 1.0;
    }
    if distance >= f64::from(source.max_distance) {
        return 0.0;
    }
    let min = f64::from(source.min_distance);
    let d = distance.max(min);
    match source.attenuation {
        Attenuation::Linear => (1.0
            - f64::from(source.rolloff) * (d - min) / (f64::from(source.max_distance) - min))
            .clamp(0.0, 1.0),
        _ => min / (min + f64::from(source.rolloff) * (d - min)),
    }
}

/// Emission-time delay in seconds for source-to-listener vector `delta_m`
/// (metres) and source velocity `v` (m/s): the positive root of
/// `|delta + v D| = c D`.
pub(crate) fn retarded_delay(delta_m: [f64; 3], v: [f64; 3], c: f64) -> f64 {
    let speed = dot(v, v).sqrt();
    let v = if speed > 0.5 * c {
        v.map(|x| x * 0.5 * c / speed)
    } else {
        v
    };
    let a = c * c - dot(v, v);
    let b = dot(delta_m, v);
    (b + (b * b + a * dot(delta_m, delta_m)).sqrt()) / a
}

impl VoiceDsp {
    /// Allocates delay lines for `max_delay_s` at `rate`.
    pub(crate) fn new(rate: u32, max_delay_s: f32, head: &HeadModel) -> Box<Self> {
        let max_delay = (f64::from(max_delay_s) * f64::from(rate)).ceil();
        let capacity = max_delay as usize + head.max_ear_delay().ceil() as usize + BLOCK + 8;
        Box::new(Self {
            raw: DelayLine::new(capacity),
            direct: DelayLine::new(capacity),
            max_delay,
            filter: BandFilter::default(),
            direct_lanes: BandRamp::new([0.0; BANDS]),
            prop_direct: [1.0; BANDS],
            prop_send: 1.0,
            override_dir: DirRamp::new(FRONT),
            override_blend: Ramp::new(0.0),
            taps: TapBank::new(capacity),
            send: Ramp::new(0.0),
            pan: [Ramp::new(0.0); 2],
            ears: [Ear::new(); 2],
            pinna: [Pinna::default(), Pinna::default()],
            pinna_delays: [Ramp::new(0.0); PINNA_ECHOES],
            renderer: SpatialRenderer::default(),
            started: false,
            last_pos: [0.0; 3],
            velocity: [0.0; 3],
            since_move: 0,
            interval: 0,
            delay0: 0.0,
            delay: 0.0,
            delay_step: 0.0,
            delay_left: 0,
            snap_to: None,
            duck: Ramp::new(1.0),
            tail: None,
            hero: None,
        })
    }

    /// Whether the first mix call has initialised this state.
    pub(crate) fn started(&self) -> bool {
        self.started
    }
    /// Delay-line capacity this state was built for.
    pub(crate) fn built_for(&self, rate: u32, max_delay_s: f32) -> bool {
        self.max_delay == (f64::from(max_delay_s) * f64::from(rate)).ceil()
    }

    /// Adopts published propagation (`None` = neutral: unity direct, no taps).
    pub(crate) fn apply(&mut self, p: Option<&VoicePropagation>, rate: u32) {
        let ramp = PARAM_RAMP_FRAMES;
        let Some(p) = p else {
            self.prop_direct = [1.0; BANDS];
            self.prop_send = 1.0;
            self.override_blend.set(0.0, ramp);
            self.taps.silence();
            return;
        };
        self.prop_direct = p.direct.map(|g| sanitize(g, 0.0, 16.0));
        self.prop_send = sanitize(p.reverb_send, 0.0, 1.0);
        match p.direction.and_then(|d| normalize(d.map(f64::from))) {
            Some(dir) => {
                if self.override_blend.target() == 0.0 && self.override_blend.settled() {
                    self.override_dir = DirRamp::new(dir);
                } else {
                    self.override_dir.set(dir, ramp);
                }
                self.override_blend.set(1.0, ramp);
            }
            None => self.override_blend.set(0.0, ramp),
        }
        let count = usize::from(p.tap_count).min(MAX_REFLECTION_TAPS);
        self.taps.apply(&p.taps[..count], rate);
    }

    /// Per-mix-call parameter update. `gain` is voice gain times bus gain.
    pub(crate) fn prepare(
        &mut self,
        ctx: &Context<'_>,
        spatial: &SpatialOptions,
        acoustics: &crate::acoustic::VoiceAcoustics,
        gain: f32,
        frames: usize,
    ) {
        let fs = f64::from(ctx.rate);
        let fresh = !self.started || self.renderer != ctx.env.renderer;
        self.renderer = ctx.env.renderer;
        // Source motion.
        let pos = spatial.position.map(f64::from);
        let moved = self.track_motion(pos, ctx.listener.moved, frames);

        // Geometry.
        let delta: [f64; 3] = std::array::from_fn(|i| pos[i] - ctx.listener.position[i]);
        let distance = dot(delta, delta).sqrt();
        let mpu = f64::from(acoustics.metres_per_unit);
        let distance_m = distance * mpu;
        let volume = distance_volume(spatial, distance) as f32;
        let audible = if volume > 0.0 || spatial.attenuation == Attenuation::None {
            1.0
        } else {
            0.0
        };
        let geometric = ctx.listener.direction(delta);
        let blend = f64::from(self.override_blend.advance(frames));
        let dir = if blend <= 0.0 {
            geometric
        } else {
            let o = self.override_dir.at(frames);
            normalize(std::array::from_fn(|i| {
                geometric[i] * (1.0 - blend) + o[i] * blend
            }))
            .unwrap_or(o)
        };
        self.override_dir.advance(frames);

        // Propagation delay and Doppler.
        let c = f64::from(ctx.env.speed_of_sound);
        let target = if acoustics.propagation_delay {
            let delta_m = delta.map(|d| -d * mpu);
            let v = self.velocity.map(|x| x * fs * mpu);
            let physical = retarded_delay(delta_m, v, c) * fs;
            if !self.started {
                self.delay0 = physical;
            }
            self.delay0 + f64::from(acoustics.doppler) * (physical - self.delay0)
        } else {
            0.0
        };
        self.set_delay(
            target.clamp(0.0, self.max_delay),
            moved.unwrap_or(frames as u64).max(1),
        );

        // Gains.
        let air: [f32; BANDS] = if acoustics.air_absorption {
            ctx.env
                .air_np_per_m
                .map(|m| (-f64::from(m) * distance_m).exp() as f32)
        } else {
            [1.0; BANDS]
        };
        let ramp = if fresh { 0 } else { PARAM_RAMP_FRAMES };
        let direct: [f32; BANDS] =
            std::array::from_fn(|b| volume * gain * self.prop_direct[b] * air[b]);
        self.direct_lanes.set(ctx.design.lanes(direct), ramp);
        self.send.set(
            gain * acoustics.reverb_send * self.prop_send * audible,
            ramp,
        );

        // Spatializer targets, ramped across this call.
        let spread = if fresh { 0 } else { frames };
        self.set_spatializer(ctx.head, dir, spread);
        let targets = TapTargets {
            renderer: self.renderer,
            gain: gain * audible,
            frames,
            ramp,
            fresh,
        };
        self.taps.prepare(ctx.design, ctx.head, &targets);
        self.started = true;
    }

    /// Updates the source velocity; returns the frames between the latest
    /// source or listener positions, if either moved.
    fn track_motion(
        &mut self,
        pos: [f64; 3],
        listener_moved: Option<u64>,
        frames: usize,
    ) -> Option<u64> {
        let mut moved = listener_moved;
        if !self.started {
            self.last_pos = pos;
        } else if pos != self.last_pos {
            let dt = self.since_move.max(1);
            self.velocity = std::array::from_fn(|i| (pos[i] - self.last_pos[i]) / dt as f64);
            self.last_pos = pos;
            self.interval = dt;
            self.since_move = 0;
            moved = Some(moved.map_or(dt, |m| m.max(dt)));
        } else if self.since_move > 2 * self.interval + 4096 {
            self.velocity = [0.0; 3];
        }
        self.since_move += frames as u64;
        moved
    }

    /// Sets the pan or binaural targets toward `dir`, ramped over `spread` frames.
    fn set_spatializer(&mut self, head: &HeadModel, dir: [f64; 3], spread: usize) {
        match self.renderer {
            SpatialRenderer::StereoPan => set_pan(&mut self.pan, dir, spread),
            SpatialRenderer::Binaural => {
                set_ears(&mut self.ears, head, dir, spread);
                let (az, el) = hrtf::azimuth_elevation(dir);
                let pd = head.pinna_delays(az, el);
                for k in 0..PINNA_ECHOES {
                    self.pinna_delays[k].set(pd[k], spread);
                }
            }
        }
    }

    fn set_delay(&mut self, target: f64, ramp_len: u64) {
        if !self.started {
            self.delay = target;
            self.delay_left = 0;
            return;
        }
        if let Some(pending) = &mut self.snap_to {
            *pending = target;
            return;
        }
        let change = target - self.delay;
        if change == 0.0 {
            self.delay_left = 0;
        } else if change.abs() / ramp_len as f64 > MAX_SLOPE {
            self.snap_to = Some(target);
            self.duck.set(0.0, SNAP_FRAMES);
        } else {
            self.delay_step = change / ramp_len as f64;
            self.delay_left = ramp_len;
        }
    }

    fn advance_delay(&mut self, dly: &mut [f64], duck: &mut [f32]) {
        for (d, g) in dly.iter_mut().zip(duck.iter_mut()) {
            if let Some(t) = self.snap_to
                && self.duck.settled()
                && self.duck.value() == 0.0
            {
                self.delay = t;
                self.delay_left = 0;
                self.snap_to = None;
                self.duck.set(1.0, SNAP_FRAMES);
            }
            if self.delay_left > 0 {
                self.delay += self.delay_step;
                self.delay_left -= 1;
            }
            *d = self.delay;
            *g = self.duck.next();
        }
    }

    /// Starts draining after the clip ended (once).
    pub(crate) fn end_input(&mut self) {
        if self.tail.is_none() {
            let taps = self.taps.longest_delay();
            self.tail = Some((self.delay + taps) as u64 + 64 + 2 * BLOCK as u64);
        }
    }
    /// True once the propagation tail has fully played after the clip ended.
    pub(crate) fn drained(&self) -> bool {
        self.tail == Some(0)
    }

    /// Renders one block (`mono.len() <= BLOCK`) into `out` and the reverb send.
    ///
    /// Whenever a path's delay and gains are constant across the block (the
    /// common steady state), it reads the delay line with block reads and runs
    /// its filters with fixed coefficients; otherwise it evaluates every ramp
    /// per sample.
    pub(crate) fn render(
        &mut self,
        design: &BandDesign,
        head: &HeadModel,
        pinna_on: bool,
        mono: &[f32],
        out: &mut [[f32; 2]],
        send: Send<'_>,
    ) {
        let n = mono.len();
        let mut rows = [[0.0f32; BANDS]; BLOCK];
        self.filter.split(design, mono, &mut rows[..n]);
        let mut fd = [0.0f32; BLOCK];
        band::mix(&rows[..n], &mut fd[..n], &mut self.direct_lanes);
        self.taps.push(&rows[..n]);
        for i in 0..n {
            self.raw.push(mono[i]);
            self.direct.push(fd[i]);
        }
        let steady = self.delay_left == 0 && self.snap_to.is_none() && self.duck.settled();
        // The delay moves linearly across the whole block (constant or ramping).
        let linear = self.snap_to.is_none()
            && self.duck.settled()
            && (self.delay_left == 0 || self.delay_left >= n as u64);
        let d0 = self.delay;
        let mut dly = [0.0f64; BLOCK];
        let mut duck = [1.0f32; BLOCK];
        self.advance_delay(&mut dly[..n], &mut duck[..n]);
        let (first, last) = (dly[0], dly[n - 1]);
        let read = BlockRead {
            steady,
            linear,
            d0,
            dly: &dly[..n],
            duck: &duck[..n],
        };
        let mut vout = [[0.0f32; 2]; BLOCK];
        let mut tmp = [0.0f32; BLOCK];

        self.render_send(&read, mono, send, &mut tmp);

        let a1 = head.a1();
        match self.renderer {
            SpatialRenderer::StereoPan => self.render_pan(&read, &mut vout, &mut tmp),
            SpatialRenderer::Binaural => {
                self.render_binaural(&read, a1, pinna_on, &mut vout, &mut tmp);
            }
        }

        // Per-sample read position shared by every tap (delay plus block age).
        // Taps read `BASE` further back like the direct path, so a tap of
        // delay `t` arrives exactly `t` after the direct sound.
        let mut base = [0.0f64; BLOCK];
        for (i, b) in base[..n].iter_mut().enumerate() {
            *b = dly[i] + age(n, i);
        }
        self.taps.render(
            &TapBlock {
                renderer: self.renderer,
                a1,
                steady,
                linear,
                first: first + BASE,
                last: last + BASE,
                d0: d0 + BASE,
                base: &base[..n],
            },
            &mut vout[..n],
        );

        for i in 0..n {
            out[i][0] += vout[i][0] * duck[i];
            out[i][1] += vout[i][1] * duck[i];
        }
        if let Some(t) = &mut self.tail {
            *t = t.saturating_sub(n as u64);
        }
    }

    /// Adds the voice's reverb send to its bus.
    fn render_send(
        &mut self,
        read: &BlockRead<'_>,
        mono: &[f32],
        send: Send<'_>,
        tmp: &mut [f32; BLOCK],
    ) {
        let n = mono.len();
        match send {
            Send::Shared(bus) => {
                if read.steady && self.send.settled() {
                    let g = self.send.value() * read.duck[0];
                    if g != 0.0 {
                        self.raw.read_hermite_block(read.d0 + BASE, &mut tmp[..n]);
                        for (b, s) in bus.iter_mut().zip(&tmp[..n]) {
                            *b += s * g;
                        }
                    }
                } else if read.linear {
                    self.raw.read_sweep(
                        read.first() + BASE,
                        read.last() + BASE,
                        true,
                        &mut tmp[..n],
                    );
                    for (b, s) in bus.iter_mut().zip(&tmp[..n]) {
                        *b += s * self.send.next();
                    }
                } else {
                    for i in 0..n {
                        let g = self.send.next() * read.duck[i];
                        if g != 0.0 {
                            bus[i] += self.raw.read_hermite(read.dly[i] + age(n, i)) * g;
                        }
                    }
                }
            }
            Send::Hero(bus) => {
                for i in 0..n {
                    bus[i] += mono[i] * self.send.next();
                }
            }
        }
    }

    /// Renders the direct path with equal-power panning.
    fn render_pan(
        &mut self,
        read: &BlockRead<'_>,
        vout: &mut [[f32; 2]; BLOCK],
        tmp: &mut [f32; BLOCK],
    ) {
        let n = read.dly.len();
        if read.steady && self.pan[0].settled() && self.pan[1].settled() {
            let (l, r) = (self.pan[0].value(), self.pan[1].value());
            self.direct
                .read_hermite_block(read.d0 + BASE, &mut tmp[..n]);
            for (o, s) in vout[..n].iter_mut().zip(&tmp[..n]) {
                o[0] += s * l;
                o[1] += s * r;
            }
        } else {
            if read.linear {
                self.direct.read_sweep(
                    read.first() + BASE,
                    read.last() + BASE,
                    true,
                    &mut tmp[..n],
                );
            } else {
                for (i, t) in tmp[..n].iter_mut().enumerate() {
                    *t = self.direct.read_hermite(read.dly[i] + age(n, i));
                }
            }
            for (o, s) in vout[..n].iter_mut().zip(&tmp[..n]) {
                o[0] += s * self.pan[0].next();
                o[1] += s * self.pan[1].next();
            }
        }
    }

    /// Renders the direct path through both ears.
    fn render_binaural(
        &mut self,
        read: &BlockRead<'_>,
        a1: f32,
        pinna_on: bool,
        vout: &mut [[f32; 2]; BLOCK],
        tmp: &mut [f32; BLOCK],
    ) {
        let n = read.dly.len();
        // Pinna echo delays move by a small fraction of a sample per
        // block, so each block uses the value reached at its middle.
        let half = n / 2;
        let delays: [f32; PINNA_ECHOES] = std::array::from_fn(|k| {
            let mid = self.pinna_delays[k].advance(half);
            self.pinna_delays[k].advance(n - half);
            mid
        });
        for e in 0..2 {
            let ear = &mut self.ears[e];
            let pinna = &mut self.pinna[e];
            if read.steady && ear.itd.settled() && ear.shadow.settled() {
                let d = read.d0 + f64::from(ear.itd.value()) + BASE;
                self.direct.read_hermite_block(d, &mut tmp[..n]);
                ear.shadow.run(a1, &mut tmp[..n], 1.0);
            } else {
                let itd_linear = ear.itd.linear_over(n);
                let mut itd = [0.0f32; BLOCK];
                ear.itd.fill(&mut itd[..n]);
                if read.linear && itd_linear {
                    let a = read.first() + f64::from(itd[0]) + BASE;
                    let b = read.last() + f64::from(itd[n - 1]) + BASE;
                    self.direct.read_sweep(a, b, true, &mut tmp[..n]);
                } else {
                    for (i, t) in tmp[..n].iter_mut().enumerate() {
                        *t = self
                            .direct
                            .read_hermite(read.dly[i] + f64::from(itd[i]) + age(n, i));
                    }
                }
                ear.shadow.run_ramped(a1, &mut tmp[..n]);
            }
            if pinna_on {
                pinna.run(&mut tmp[..n], &delays);
            }
            for (o, s) in vout[..n].iter_mut().zip(&tmp[..n]) {
                o[e] += s * EAR_GAIN;
            }
            ear.shadow.flush();
            pinna.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retarded_delay_gives_source_doppler() {
        let c = 343.0;
        // Source 30 m away approaching at 20 m/s along the line of sight.
        let d0 = retarded_delay([30.0, 0.0, 0.0], [20.0, 0.0, 0.0], c);
        let d1 = retarded_delay([30.0 - 20.0 * 0.01, 0.0, 0.0], [20.0, 0.0, 0.0], c);
        let ratio = 1.0 - (d1 - d0) / 0.01;
        assert!((ratio - c / (c - 20.0)).abs() < 1e-9, "{ratio}");
        assert!((retarded_delay([0.0, 3.43, 0.0], [0.0; 3], c) - 0.01).abs() < 1e-12);
    }

    #[test]
    fn distance_law_matches_legacy_rules() {
        let s = SpatialOptions {
            enabled: true,
            ..Default::default()
        };
        assert_eq!(distance_volume(&s, 0.5), 1.0);
        assert!((distance_volume(&s, 4.0) - 0.25).abs() < 1e-12);
        assert_eq!(distance_volume(&s, 100.0), 0.0);
    }
}
