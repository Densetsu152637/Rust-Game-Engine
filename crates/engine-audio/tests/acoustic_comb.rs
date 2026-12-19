//! Comb filtering between the direct sound and one early-reflection tap,
//! rendered through the real mixer path and analysed with an FFT: the notches
//! sit at `(2k + 1) / (2 dt)` for tap delay `dt`, and a gliding tap delay (a
//! moving listener) moves them smoothly without clicks or zipper noise.
//! Deterministic and offline: the groundwork for a measured sweep.

mod acoustic_util;

use acoustic_util::*;
use engine_audio::acoustic::{
    AcousticPublisher, BANDS, ReflectionTap, ReverbRenderer, SpatialRenderer,
};
use engine_audio::{AudioEngine, VoiceHandle};

/// Tap amplitude relative to the direct sound.
const TAP_GAIN: f32 = 0.9;
/// Mix call size, as a game would issue it.
const BLOCK: usize = 512;
/// FFT segment for the spectral estimates (11.7 Hz bins at 48 kHz).
const SEG: usize = 4096;

/// Frontal StereoPan voice playing `input` with unit direct gains and one
/// frontal tap of `delay_s`.
fn scene(input: Vec<f32>, delay_s: f32) -> (AudioEngine, AcousticPublisher, VoiceHandle) {
    let (engine, control, mut publisher) =
        setup(environment(SpatialRenderer::StereoPan, ReverbRenderer::Off));
    let voice = control
        .play(clip(input), acoustic_options([0.0, 0.0, -1.0]))
        .unwrap();
    publish_tap(&mut publisher, voice, delay_s);
    (engine, publisher, voice)
}

fn publish_tap(publisher: &mut AcousticPublisher, voice: VoiceHandle, delay_s: f32) {
    publish_voices(
        publisher,
        &[(voice, &|p| {
            p.direct = [1.0; BANDS];
            p.taps[0] = ReflectionTap {
                delay_s,
                gains: [TAP_GAIN; BANDS],
                direction: [0.0, 0.0, -1.0],
            };
            p.tap_count = 1;
        })],
        None,
    );
}

/// H1 transfer magnitude per FFT bin from `x` to `y` over Hann segments with
/// 50 % overlap, using the samples `range`.
fn transfer_spectrum(x: &[f32], y: &[f32], range: std::ops::Range<usize>) -> Vec<f64> {
    let window: Vec<f64> = (0..SEG)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / SEG as f64).cos())
        .collect();
    let spectrum = |s: &[f32]| {
        let mut re: Vec<f64> = s
            .iter()
            .zip(&window)
            .map(|(v, w)| f64::from(*v) * w)
            .collect();
        let mut im = vec![0.0; SEG];
        fft(&mut re, &mut im, false);
        (re, im)
    };
    let mut sxy = vec![(0.0, 0.0); SEG / 2];
    let mut sxx = vec![0.0; SEG / 2];
    let mut start = range.start;
    while start + SEG <= range.end {
        let (xr, xi) = spectrum(&x[start..start + SEG]);
        let (yr, yi) = spectrum(&y[start..start + SEG]);
        for k in 0..SEG / 2 {
            // conj(X) * Y
            sxy[k].0 += xr[k] * yr[k] + xi[k] * yi[k];
            sxy[k].1 += xr[k] * yi[k] - xi[k] * yr[k];
            sxx[k] += xr[k] * xr[k] + xi[k] * xi[k];
        }
        start += SEG / 2;
    }
    sxy.iter()
        .zip(&sxx)
        .map(|(c, p)| c.0.hypot(c.1) / p)
        .collect()
}

fn bin_hz(k: f64) -> f64 {
    k * FS / SEG as f64
}

/// Frequency of the deepest point of `h` within `[lo, hi]` Hz, refined by a
/// parabola through the neighbouring bins (in dB).
fn notch_in(h: &[f64], lo: f64, hi: f64) -> (f64, f64) {
    let a = (lo / bin_hz(1.0)).ceil() as usize;
    let b = ((hi / bin_hz(1.0)).floor() as usize).min(h.len() - 2);
    let k = (a..=b)
        .min_by(|i, j| h[*i].total_cmp(&h[*j]))
        .expect("non-empty range");
    let (l, c, r) = (db(h[k - 1]), db(h[k]), db(h[k + 1]));
    let offset = 0.5 * (l - r) / (l - 2.0 * c + r);
    (bin_hz(k as f64 + offset.clamp(-0.5, 0.5)), h[k])
}

#[test]
fn notches_sit_at_odd_multiples_of_half_the_inverse_delay() {
    let delay_s = 0.001; // 48 samples: notches every 1 kHz from 500 Hz.
    let input = noise(1 << 17, 11, 0.5);
    let (mut engine, _publisher, _voice) = scene(input.clone(), delay_s);
    let (left, _) = render(&mut engine, input.len(), BLOCK);
    // Skip the tap's fade-in.
    let h = transfer_spectrum(&input, &left, 8192..input.len());
    let peak = h.iter().copied().fold(0.0, f64::max);
    // Frontal equal-power pan: each path is scaled by 1/sqrt(2).
    let pan = std::f64::consts::FRAC_1_SQRT_2;
    let want_peak = pan * (1.0 + f64::from(TAP_GAIN));
    assert!(
        (db(peak) - db(want_peak)).abs() < 0.5,
        "comb peak {:.2} dB, expected {:.2} dB",
        db(peak),
        db(want_peak)
    );
    let ideal_depth = db((1.0 - f64::from(TAP_GAIN)) / (1.0 + f64::from(TAP_GAIN)));
    for k in 0..12 {
        let want = (2 * k + 1) as f64 / (2.0 * f64::from(delay_s));
        let (got, value) = notch_in(&h, want - 250.0, want + 250.0);
        let depth = db(value / peak);
        println!(
            "notch {k}: {got:.1} Hz (want {want:.1}), depth {depth:.1} dB (ideal {ideal_depth:.1})"
        );
        assert!(
            (got - want).abs() < 0.5 * bin_hz(1.0),
            "notch {k}: {got} Hz vs {want} Hz"
        );
        assert!(depth < -15.0, "notch {k} only {depth:.1} dB deep");
    }
}

/// Renders `input` while the tap delay holds at `from_s`, glides to `to_s`
/// (re-published every mix call, as a moving listener would), then holds.
/// Returns the left output and the sample ranges of the three phases.
fn glide(input: &[f32], from_s: f32, to_s: f32) -> (Vec<f32>, [std::ops::Range<usize>; 3]) {
    let (mut engine, mut publisher, voice) = scene(input.to_vec(), from_s);
    let phase = input.len() / 3 / BLOCK * BLOCK;
    let steps = phase / BLOCK;
    let mut out = vec![0.0f32; input.len() * 2];
    for (i, chunk) in out.chunks_mut(BLOCK * 2).enumerate() {
        if (steps..2 * steps).contains(&i) {
            let t = (i - steps + 1) as f32 / steps as f32;
            publish_tap(&mut publisher, voice, from_s + (to_s - from_s) * t);
        }
        engine.mix(chunk).unwrap();
    }
    let (left, _) = split(&out);
    (left, [0..phase, phase..2 * phase, 2 * phase..input.len()])
}

#[test]
fn a_gliding_tap_moves_the_notches_smoothly() {
    let (from, to) = (0.001f32, 0.0015f32);
    let input = noise(3 * (1 << 16), 5, 0.5);
    let (left, [hold, ramp, end]) = glide(&input, from, to);
    let first_notch = |range: std::ops::Range<usize>, around: f64| {
        let h = transfer_spectrum(&input, &left, range);
        notch_in(&h, around * 0.6, around * 1.4).0
    };
    let before = first_notch(hold.start + 8192..hold.end, 500.0);
    let after = first_notch(end.start + 8192..end.end, 333.3);
    println!("first notch {before:.1} Hz -> {after:.1} Hz");
    assert!((before - 500.0).abs() < 6.0, "{before}");
    assert!((after - 1.0 / (2.0 * f64::from(to))).abs() < 6.0, "{after}");
    // During the glide the notch tracks the delay window by window (two
    // averaged segments each, half overlapping), moving monotonically within
    // the estimate's noise and without jumps.
    let windows: Vec<f64> = (ramp.start..ramp.end - 2 * SEG)
        .step_by(SEG)
        .map(|s| first_notch(s..s + 2 * SEG, 420.0))
        .collect();
    println!("notch during the glide: {windows:.1?}");
    for w in windows.windows(2) {
        assert!(w[1] <= w[0] + 6.0, "notch moved back: {w:?}");
        assert!(w[0] - w[1] < 30.0, "notch jumped: {w:?}");
    }
    assert!(
        windows[0] > windows[windows.len() - 1] + 80.0,
        "{windows:?}"
    );
}

#[test]
fn a_gliding_tap_is_click_free() {
    // A low sine through the gliding comb: any discontinuity in the tap read
    // position or gain shows up as a sample step far above the signal's own
    // slope, and as broadband (zipper) energy far above the sine.
    let freq = 300.0;
    let amp = 0.5f32;
    let n = 3 * (1 << 16);
    let input: Vec<f32> = (0..n)
        .map(|i| amp * (2.0 * std::f64::consts::PI * freq * i as f64 / FS).sin() as f32)
        .collect();
    let (left, [_, ramp, _]) = glide(&input, 0.001, 0.0015);
    let pan = std::f32::consts::FRAC_1_SQRT_2;
    let slope = 2.0 * std::f32::consts::PI * freq as f32 / RATE as f32 * amp;
    let bound = slope * pan * (1.0 + TAP_GAIN) * 1.05;
    let worst = left[ramp.start..ramp.end]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0f32, f32::max);
    println!("largest step {worst:.5} (bound {bound:.5})");
    assert!(worst <= bound, "step {worst} exceeds {bound}");
    let total = band_energy(&left[ramp.clone()], 20.0, 20_000.0);
    let zipper = band_energy(&left[ramp], 2_000.0, 20_000.0);
    let ratio = 10.0 * (zipper / total).log10();
    println!("energy above 2 kHz during the glide: {ratio:.1} dB");
    assert!(ratio < -80.0, "zipper energy {ratio:.1} dB");
}
