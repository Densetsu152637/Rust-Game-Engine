//! Node acoustics-sweep: a measured listener sweep over a rigid floor.
//!
//! End to end through the CPU propagation service and the offline mixer: a
//! static source 1.5 m above a rigid floor (absorption 0 in every band) and a
//! listener at 1.5 m whose horizontal distance runs from 2 m to 8 m. The floor
//! reflection is the only tap (`reflection_order` 1, no diffraction, no air
//! absorption, reverb off, `StereoPan`), so the mixed output is a two-path comb
//! with notches at `(2k + 1) / (2 dt)`.
//!
//! The notch part plays a looped 4096-sample periodic noise probe built in the
//! frequency domain (unit magnitude per bin, seeded random phase): once the
//! parameters have settled, every 4096-sample output window is a circular
//! convolution, so `|H(k)| = |Y(k)| / |X(k)|` is exact per bin without a window.
//! The prediction comes from the published `ReflectionTap` (delay and 1 kHz
//! band gains). The click part glides the listener from 2 m to 8 m over 64
//! blocks under a looped 250 Hz sine and compares the largest second
//! difference with a static render.
//!
//! The FFT helper is copied from `crates/engine-audio/tests/acoustic_util` (no
//! dependency on another crate's test module).

use engine_acoustics::*;
use engine_audio::acoustic::{
    BAND_CENTERS_HZ, MixerEnvironment, ReflectionTap, ReverbRenderer, SpatialRenderer,
    VoiceAcoustics,
};
use engine_audio::{
    Attenuation, AudioConfig, AudioControl, AudioEngine, Clip, Listener, PlayOptions,
    SpatialOptions, VoiceHandle,
};
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

const RATE: u32 = 48_000;
const FS: f64 = RATE as f64;
/// Mix block in frames.
const BLOCK: usize = 512;
/// Probe period and analysis length in samples.
const PERIOD: usize = 4096;
const BIN_HZ: f64 = FS / PERIOD as f64;
const SPEED_OF_SOUND: f64 = 343.0;
/// Source and listener height above the floor (y = 0).
const HEIGHT: f32 = 1.5;
const SOURCE: [f32; 3] = [0.0, HEIGHT, 0.0];
const POSITIONS: usize = 16;
const NEAR_M: f64 = 2.0;
const FAR_M: f64 = 8.0;
/// Blocks mixed after each publish before measuring (2048 frames).
const SETTLE_BLOCKS: usize = 4;
/// Blocks measured per position: one probe period.
const MEASURE_BLOCKS: usize = PERIOD / BLOCK;
/// The mixer's tap re-match window (`TAP_MATCH_S` in engine-audio).
const TAP_MATCH_S: f64 = 0.000_5;
const NOTCH_LIMIT_HZ: f64 = 4_000.0;
const MAX_K: usize = 2;
const BIN_TOLERANCE: usize = 2;
/// Largest allowed difference between measured and expected notch depth.
const DEPTH_TOLERANCE_DB: f64 = 1.0;
const CLICK_BLOCKS: usize = 64;
const SINE_HZ: f64 = 250.0;

// ---- Copied from engine-audio/tests/acoustic_util ----

/// In-place radix-2 complex FFT (f64, analysis only).
fn fft(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    assert!(n.is_power_of_two());
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if j > i {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut size = 2;
    while size <= n {
        let half = size / 2;
        let step = sign * 2.0 * PI / size as f64;
        for start in (0..n).step_by(size) {
            for k in 0..half {
                let (s, c) = (step * k as f64).sin_cos();
                let (a, b) = (start + k, start + k + half);
                let br = re[b] * c - im[b] * s;
                let bi = re[b] * s + im[b] * c;
                re[b] = re[a] - br;
                im[b] = im[a] - bi;
                re[a] += br;
                im[a] += bi;
            }
        }
        size *= 2;
    }
    if inverse {
        for i in 0..n {
            re[i] /= n as f64;
            im[i] /= n as f64;
        }
    }
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

// ---- Probe signals ----

/// xorshift64* in [0, 1).
fn uniform(state: &mut u64) -> f64 {
    *state ^= *state >> 12;
    *state ^= *state << 25;
    *state ^= *state >> 27;
    (state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1u64 << 53) as f64
}

/// One period of real periodic noise: unit magnitude in every bin from 1 to
/// `PERIOD / 2 - 1` with seeded random phase (DC and Nyquist empty), scaled
/// to a peak of 0.5.
fn periodic_noise(seed: u64) -> Vec<f32> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut re = vec![0.0; PERIOD];
    let mut im = vec![0.0; PERIOD];
    for k in 1..PERIOD / 2 {
        let phase = 2.0 * PI * uniform(&mut state);
        let (s, c) = phase.sin_cos();
        re[k] = c;
        im[k] = s;
        re[PERIOD - k] = c;
        im[PERIOD - k] = -s;
    }
    fft(&mut re, &mut im, true);
    let peak = re.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    re.iter().map(|v| (0.5 * v / peak) as f32).collect()
}

/// Magnitude spectrum of one period (bins 0 to `PERIOD / 2`).
fn magnitude(x: &[f32]) -> Vec<f64> {
    assert_eq!(x.len(), PERIOD);
    let mut re: Vec<f64> = x.iter().map(|v| f64::from(*v)).collect();
    let mut im = vec![0.0; PERIOD];
    fft(&mut re, &mut im, false);
    (0..=PERIOD / 2).map(|k| re[k].hypot(im[k])).collect()
}

// ---- Scene ----

fn floor_world() -> AcousticWorld {
    let mut b = AcousticWorldBuilder::new(WorldLimits::default()).with_revision(1);
    let rigid = b
        .add_material(AcousticMaterial {
            absorption: [0.0; BANDS],
            scattering: 0.0,
            transmission: [0.0; BANDS],
        })
        .unwrap();
    let e = 100.0;
    let mesh = b
        .add_mesh(AcousticMesh {
            positions: vec![[-e, 0.0, -e], [-e, 0.0, e], [e, 0.0, e], [e, 0.0, -e]],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            materials: vec![rigid],
        })
        .unwrap();
    b.add_instance(mesh, IDENTITY_AFFINE, Mobility::Static, u8::MAX)
        .unwrap();
    b.build().unwrap()
}

/// Listener at horizontal distance `d` behind the source on +Z, facing it
/// (the source is straight ahead, so direct and floor paths pan alike).
fn listener_at(d: f64) -> [f32; 3] {
    [0.0, HEIGHT, d as f32]
}

/// What the parameter hook saw in the published frame.
#[derive(Clone, Debug, Default)]
struct Published {
    direct: BandGains,
    taps: Vec<ReflectionTap>,
}

struct Rig {
    engine: AudioEngine,
    control: AudioControl,
    service: AcousticsService,
    voice: VoiceHandle,
    published: Arc<Mutex<Option<Published>>>,
    sequence: u64,
}

impl Rig {
    fn new(samples: Vec<f32>, start_m: f64) -> Self {
        let engine = AudioEngine::offline(AudioConfig {
            sample_rate: RATE,
            max_voices: 8,
        })
        .unwrap();
        let control = engine.control();
        control
            .set_environment(MixerEnvironment {
                renderer: SpatialRenderer::StereoPan,
                reverb: ReverbRenderer::Off,
                ..Default::default()
            })
            .unwrap();
        control.set_listener(listener(start_m)).unwrap();
        let publisher = control.acoustic_publisher().unwrap();
        let clip = Clip::new(RATE, 1, samples).unwrap();
        let voice = control
            .play(
                clip,
                PlayOptions {
                    looped: true,
                    spatial: SpatialOptions {
                        enabled: true,
                        position: SOURCE,
                        // Spreading comes only from the published gains, so the
                        // mixed tap-to-direct ratio is the published one.
                        attenuation: Attenuation::None,
                        ..Default::default()
                    },
                    acoustics: VoiceAcoustics {
                        enabled: true,
                        propagation_delay: true,
                        air_absorption: false,
                        reverb_send: 0.0,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
        let mut service = AcousticsService::new(
            ServiceConfig {
                preference: BackendPreference::Cpu,
                mode: ServiceMode::Synchronous,
                update_hz: 60.0,
                reverb_update_hz: 1.0,
                settings: settings(),
                backends: Vec::new(),
            },
            publisher,
        )
        .unwrap();
        let published = Arc::new(Mutex::new(None));
        let slot = published.clone();
        service.set_param_hook(Some(Box::new(move |_result, frame| {
            let v = frame.voices.first().expect("one acoustic voice");
            *slot.lock().unwrap() = Some(Published {
                direct: v.direct,
                taps: v.taps[..usize::from(v.tap_count)].to_vec(),
            });
        })));
        service.set_world(floor_world());
        Self {
            engine,
            control,
            service,
            voice,
            published,
            sequence: 0,
        }
    }

    /// Moves the listener (mixer and propagation) and publishes one update.
    fn move_to(&mut self, d: f64) -> Published {
        self.control.set_listener(listener(d)).unwrap();
        self.sequence += 1;
        self.service
            .submit(PropagationRequest {
                sequence: self.sequence,
                listener: ListenerPose {
                    position: listener_at(d),
                    forward: [0.0, 0.0, -1.0],
                    up: [0.0, 1.0, 0.0],
                },
                sources: vec![SourceRequest {
                    id: self.voice.get(),
                    voice: Some(self.voice),
                    position: SOURCE,
                    radius_m: 0.25,
                    occlusion: true,
                    reflections: true,
                    reverb: false,
                    hero: false,
                    priority: 1.0,
                }],
                settings: settings(),
            })
            .unwrap();
        let result = self.service.step_blocking().unwrap();
        assert_eq!(result.backend, BackendKind::Cpu);
        self.published
            .lock()
            .unwrap()
            .take()
            .expect("the update published a frame")
    }

    /// Mixes `blocks` blocks; returns interleaved stereo.
    fn mix(&mut self, blocks: usize) -> Vec<f32> {
        let mut out = vec![0.0f32; blocks * BLOCK * 2];
        for chunk in out.chunks_mut(BLOCK * 2) {
            self.engine.mix(chunk).unwrap();
        }
        out
    }
}

fn listener(d: f64) -> Listener {
    Listener {
        position: listener_at(d),
        forward: [0.0, 0.0, -1.0],
        up: [0.0, 1.0, 0.0],
    }
}

fn settings() -> PropagationSettings {
    PropagationSettings {
        reflection_order: 1,
        reverb_rays: 0,
        diffraction: false,
        air_np_per_m: [0.0; BANDS],
        speed_of_sound: SPEED_OF_SOUND as f32,
        seed: 0x5eed,
        ..PropagationSettings::default()
    }
}

fn left(stereo: &[f32]) -> Vec<f32> {
    stereo.chunks(2).map(|f| f[0]).collect()
}

fn band_1k() -> usize {
    BAND_CENTERS_HZ.iter().position(|f| *f == 1000.0).unwrap()
}

// ---- Notch part ----

#[derive(Debug)]
struct Notch {
    k: usize,
    predicted_hz: f64,
    measured_hz: f64,
    measured_db: f64,
}

#[derive(Debug)]
struct Row {
    distance_m: f64,
    dt_s: f64,
    expected_db: f64,
    notches: Vec<Notch>,
}

/// Parabolic-vertex offset (in bins) of a minimum at the middle of `a, b, c`.
fn vertex(a: f64, b: f64, c: f64) -> f64 {
    let den = a - 2.0 * b + c;
    if den.abs() < 1e-300 {
        0.0
    } else {
        0.5 * (a - c) / den
    }
}

/// Largest `|H|` within `BIN_TOLERANCE` bins of `freq` (never bin 0, where the
/// probe is empty).
fn peak_near(h: &[f64], freq: f64) -> f64 {
    let centre = (freq / BIN_HZ).round() as usize;
    let lo = centre.saturating_sub(BIN_TOLERANCE).max(1);
    let hi = (centre + BIN_TOLERANCE).min(h.len() - 2);
    h[lo..=hi].iter().fold(0.0f64, |m, v| m.max(*v))
}

fn analyse(d: f64, published: &Published, h: &[f64]) -> Row {
    assert_eq!(
        published.taps.len(),
        1,
        "{d} m: expected exactly the floor tap, got {:?}",
        published.taps
    );
    let tap = published.taps[0];
    let dt = f64::from(tap.delay_s);
    // Cross-check the published delay against the image-source geometry.
    let direct_m = d;
    let image_m = (d * d + (2.0 * f64::from(HEIGHT)).powi(2)).sqrt();
    let geometric = (image_m - direct_m) / SPEED_OF_SOUND;
    assert!(
        (dt - geometric).abs() <= 1e-4,
        "{d} m: published tap delay {dt} s vs geometric {geometric} s"
    );
    let b = band_1k();
    let r = f64::from(tap.gains[b]) / f64::from(published.direct[b]);
    assert!(r > 0.0 && r < 1.0, "{d} m: tap ratio {r}");
    let expected_db = db((1.0 + r) / (1.0 - r));

    let mut notches = Vec::new();
    for k in 0..=MAX_K {
        let predicted = (2.0 * k as f64 + 1.0) / (2.0 * dt);
        if predicted >= NOTCH_LIMIT_HZ {
            continue;
        }
        // Search half-way to the neighbouring peaks, then require the minimum
        // to sit within the bin tolerance of the prediction.
        let centre = predicted / BIN_HZ;
        let reach = (0.25 / dt / BIN_HZ).floor().max(BIN_TOLERANCE as f64 + 1.0) as usize;
        let c = centre.round() as usize;
        let lo = c.saturating_sub(reach).max(1);
        let hi = (c + reach).min(h.len() - 2);
        let (min_bin, min_val) = (lo..=hi)
            .map(|i| (i, h[i]))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        assert!(
            min_bin > lo && min_bin < hi,
            "{d} m, k = {k}: |H| minimum at bin {min_bin} is on the search edge [{lo}, {hi}]"
        );
        assert!(
            (min_bin as f64 - centre).abs() <= BIN_TOLERANCE as f64,
            "{d} m, k = {k}: notch at bin {min_bin} ({:.1} Hz), predicted {centre:.2} ({predicted:.1} Hz)",
            min_bin as f64 * BIN_HZ
        );
        let offset = vertex(h[min_bin - 1], h[min_bin], h[min_bin + 1]);
        let measured_hz = (min_bin as f64 + offset) * BIN_HZ;
        let peaks = 0.5 * (peak_near(h, k as f64 / dt) + peak_near(h, (k as f64 + 1.0) / dt));
        let measured_db = db(peaks / min_val);
        assert!(
            measured_db >= expected_db - 3.0,
            "{d} m, k = {k}: notch depth {measured_db:.2} dB < expected {expected_db:.2} - 3 dB"
        );
        // Two-sided: the derived depth is exact for a two-path comb, so a
        // notch much deeper than predicted is as wrong as a shallow one.
        assert!(
            (measured_db - expected_db).abs() <= DEPTH_TOLERANCE_DB,
            "{d} m, k = {k}: notch depth {measured_db:.2} dB not within \
             {DEPTH_TOLERANCE_DB} dB of expected {expected_db:.2} dB"
        );
        notches.push(Notch {
            k,
            predicted_hz: predicted,
            measured_hz,
            measured_db,
        });
    }
    assert!(
        notches.iter().any(|n| n.k == 0),
        "{d} m: no k = 0 notch below {NOTCH_LIMIT_HZ} Hz"
    );
    Row {
        distance_m: d,
        dt_s: dt,
        expected_db,
        notches,
    }
}

#[test]
fn floor_comb_notches_match_the_published_tap_across_a_listener_sweep() {
    let probe = periodic_noise(21);
    let x = magnitude(&probe);
    let mut rig = Rig::new(probe, NEAR_M);
    let mut rows: Vec<Row> = Vec::new();
    let mut previous_dt: Option<f64> = None;
    for i in 0..POSITIONS {
        let d = NEAR_M + (FAR_M - NEAR_M) * i as f64 / (POSITIONS - 1) as f64;
        let published = rig.move_to(d);
        if let (Some(prev), Some(tap)) = (previous_dt, published.taps.first()) {
            // Each step must glide the existing tap, not re-match it as a new
            // path; otherwise the sweep needs more positions.
            let change = (f64::from(tap.delay_s) - prev).abs();
            assert!(
                change < TAP_MATCH_S,
                "{d} m: tap delay moved {change} s, beyond the re-match window"
            );
        }
        previous_dt = published.taps.first().map(|t| f64::from(t.delay_s));
        // The voice starts with the first position: give it extra blocks there.
        let settle = if i == 0 {
            4 * SETTLE_BLOCKS
        } else {
            SETTLE_BLOCKS
        };
        rig.mix(settle);
        let y = magnitude(&left(&rig.mix(MEASURE_BLOCKS)));
        let h: Vec<f64> = y
            .iter()
            .zip(&x)
            .map(|(y, x)| if *x > 0.0 { y / x } else { 0.0 })
            .collect();
        rows.push(analyse(d, &published, &h));
    }

    println!(
        "| Distance (m) | dt (ms) | k | Predicted notch (Hz) | Measured notch (Hz) | Expected depth (dB) | Measured depth (dB) |"
    );
    println!("| ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
    for row in &rows {
        for n in &row.notches {
            println!(
                "| {:.1} | {:.3} | {} | {:.1} | {:.1} | {:.2} | {:.2} |",
                row.distance_m,
                row.dt_s * 1e3,
                n.k,
                n.predicted_hz,
                n.measured_hz,
                row.expected_db,
                n.measured_db
            );
        }
    }

    let first: Vec<f64> = rows.iter().map(|r| r.notches[0].measured_hz).collect();
    for (w, r) in first.windows(2).zip(&rows[1..]) {
        assert!(
            w[1] > w[0],
            "k = 0 notch did not rise at {} m: {:.2} -> {:.2} Hz",
            r.distance_m,
            w[0],
            w[1]
        );
    }
}

// ---- Click part ----

/// Largest absolute second difference over both channels.
fn click_metric(stereo: &[f32]) -> f64 {
    let mut worst = 0.0f64;
    for ch in 0..2 {
        let s: Vec<f64> = stereo
            .iter()
            .skip(ch)
            .step_by(2)
            .map(|v| f64::from(*v))
            .collect();
        for w in s.windows(3) {
            worst = worst.max((w[2] - 2.0 * w[1] + w[0]).abs());
        }
    }
    worst
}

fn sine_render(glide: bool) -> Vec<f32> {
    // 4800 samples hold exactly 25 periods of 250 Hz, so the loop is seamless.
    let sine: Vec<f32> = (0..4800)
        .map(|i| (0.5 * (2.0 * PI * SINE_HZ * i as f64 / FS).sin()) as f32)
        .collect();
    let mut rig = Rig::new(sine, NEAR_M);
    rig.move_to(NEAR_M);
    rig.mix(4 * SETTLE_BLOCKS);
    let mut out = Vec::with_capacity(CLICK_BLOCKS * BLOCK * 2);
    for i in 0..CLICK_BLOCKS {
        let d = if glide {
            NEAR_M + (FAR_M - NEAR_M) * (i + 1) as f64 / CLICK_BLOCKS as f64
        } else {
            NEAR_M
        };
        rig.move_to(d);
        out.extend(rig.mix(1));
    }
    out
}

#[test]
fn a_gliding_listener_adds_no_clicks() {
    let gliding = click_metric(&sine_render(true));
    let fixed = click_metric(&sine_render(false));
    println!(
        "click metric: gliding {gliding:.6e}, static {fixed:.6e}, ratio {:.3}",
        gliding / fixed
    );
    assert!(fixed > 0.0);
    assert!(
        gliding <= 2.0 * fixed,
        "gliding render's largest second difference {gliding:e} exceeds 2x the static {fixed:e}"
    );
}
