//! Test 23 (DSP cost): 32 binaural acoustic voices with 8 reflection taps each
//! plus the FDN, at 48 kHz, must render 1 s of audio in at most 150 ms in a
//! release build, and so must 8 hero voices with the full 64 taps each.
//! Measured for a static scene and with every source moving (re-configured
//! before every 512-frame mix). Debug builds skip the timing (run with
//! `--release`); `tap_cost_probe` prints the cost per tap count.

mod acoustic_util;

use acoustic_util::*;
use engine_audio::acoustic::{
    BANDS, MAX_REFLECTION_TAPS, MixerEnvironment, ReflectionTap, ReverbParams, VoicePropagation,
};
use engine_audio::{AudioControl, AudioEngine, PlayOptions, VoiceHandle};
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_millis(150);

type Scene = (
    AudioEngine,
    AudioControl,
    Vec<(VoiceHandle, PlayOptions)>,
    engine_audio::acoustic::AcousticPublisher,
);

/// `count` binaural voices around the listener, each with `taps` reflection
/// taps, and the FDN.
fn scene(count: u32, taps: usize) -> Scene {
    let (engine, control, mut publisher) = setup(MixerEnvironment::default());
    let mut voices = Vec::new();
    for i in 0..count {
        let angle = i as f32 * 0.7;
        let mut options =
            acoustic_options([angle.cos() * 8.0, (i % 3) as f32 - 1.0, angle.sin() * 8.0]);
        options.acoustics.propagation_delay = true;
        options.acoustics.air_absorption = true;
        options.gain = 0.03;
        let voice = control
            .play(clip(noise(9600, i, 0.5)), options.clone())
            .unwrap();
        voices.push((voice, options));
    }
    let mut handles: Vec<VoiceHandle> = voices.iter().map(|(v, _)| *v).collect();
    handles.sort();
    publisher
        .publish(|frame| {
            for (i, voice) in handles.iter().enumerate() {
                let mut p = VoicePropagation::new(*voice);
                p.direct = [0.95, 0.9, 0.85, 0.8, 0.7, 0.6, 0.5, 0.4];
                for t in 0..taps {
                    let a = (i * taps + t) as f32 * 0.37;
                    // Alternate dull and bright reflections so both groups sound.
                    let tilt = if t % 2 == 0 { 0.08 } else { 0.0 };
                    p.taps[t] = ReflectionTap {
                        delay_s: 0.002 + 0.0007 * t as f32,
                        gains: std::array::from_fn(|b| 0.32 - tilt * b as f32 * 0.4),
                        direction: [a.cos(), 0.3 * a.sin(), a.sin()],
                    };
                }
                p.tap_count = taps as u8;
                frame.voices.push(p);
            }
            frame.reverb = ReverbParams {
                enabled: true,
                rt60_s: [2.0, 1.8, 1.6, 1.5, 1.3, 1.2, 1.0, 0.8],
                level: [0.3; BANDS],
                predelay_s: 0.02,
                mean_free_path_m: 6.0,
            };
            Ok(())
        })
        .unwrap();
    (engine, control, voices, publisher)
}

/// Best of three 1 s renders; `moving` moves every source before each mix.
fn measure(count: u32, taps: usize, moving: bool) -> Duration {
    let (mut engine, control, mut voices, _publisher) = scene(count, taps);
    let mut out = vec![0.0f32; 1024];
    // Warm up: adopt the frame and let the taps fade in.
    for _ in 0..20 {
        engine.mix(&mut out).unwrap();
    }
    let stats = control.acoustic_stats().unwrap();
    assert_eq!(stats.acoustic_voices, count);
    assert!(stats.reverb_active);
    let mut best = Duration::MAX;
    for _ in 0..3 {
        let started = Instant::now();
        for k in 0..(48_000 / 512) {
            if moving {
                for (voice, options) in &mut voices {
                    options.spatial.position[0] += 0.05 + 0.0005 * k as f32;
                    control.configure(*voice, options.clone()).unwrap();
                }
            }
            engine.mix(&mut out).unwrap();
        }
        best = best.min(started.elapsed());
    }
    best
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Both scenes in one test so the timings never overlap other timing tests.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is only meaningful in a release build"
)]
fn thirty_two_voices_with_taps_and_hero_voices_with_all_taps_fit_the_budget() {
    for (count, taps) in [(32, 8), (8, MAX_REFLECTION_TAPS)] {
        let still = measure(count, taps, false);
        let moving = measure(count, taps, true);
        println!(
            "1 s of {count} binaural voices x {taps} taps + FDN: static {:.1} ms, moving {:.1} ms (best of 3, budget 150 ms)",
            ms(still),
            ms(moving)
        );
        assert!(still <= BUDGET, "{count} x {taps} static {still:?}");
        assert!(moving <= BUDGET, "{count} x {taps} moving {moving:?}");
    }
}

/// Cost of 32 binaural voices per tap count, for the design record.
#[test]
#[ignore = "timing probe; run with --release -- --ignored --nocapture --test-threads=1"]
fn tap_cost_probe() {
    for taps in [0, 8, 16, 32, MAX_REFLECTION_TAPS] {
        println!(
            "32 voices x {taps:2} taps: static {:.1} ms, moving {:.1} ms",
            ms(measure(32, taps, false)),
            ms(measure(32, taps, true))
        );
    }
}
