//! Compare pooled and fresh compute dispatches while an offline mixer runs.

#[path = "../tests/common/mod.rs"]
mod common;
#[path = "../tests/common/hall.rs"]
mod hall;

use engine_acoustics::{EnergyHistogram, PropagationBackend};
use engine_acoustics_gpu::{GpuBackend, GpuOptions};
use engine_audio::acoustic::VoiceAcoustics;
use engine_audio::{AudioConfig, AudioEngine, Clip, PlayOptions, SpatialOptions};
use engine_replay::{Conditions, Sample, Variant, compare};
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant};

fn digest(output: &[EnergyHistogram]) -> u64 {
    let mut hash = DefaultHasher::new();
    for h in output {
        h.rays.hash(&mut hash);
        h.aborted.hash(&mut hash);
        h.escaped.to_bits().hash(&mut hash);
        h.mean_free_path_m.to_bits().hash(&mut hash);
        h.bin_s.to_bits().hash(&mut hash);
        h.bins.len().hash(&mut hash);
        for energy in h.bins.iter().flatten() {
            energy.to_bits().hash(&mut hash);
        }
    }
    hash.finish()
}

const PERIOD: Duration = Duration::from_millis(5);
const MISS: u64 = 1 << 32;

fn mix(stop: Receiver<()>, counts: &AtomicU64) {
    let mut audio = AudioEngine::offline(AudioConfig::default()).unwrap();
    let clip = Clip::new(48_000, 1, vec![0.02; 480]).unwrap();
    for i in 0..8 {
        let options = PlayOptions {
            looped: true,
            spatial: SpatialOptions {
                enabled: true,
                position: [i as f32 - 4.0, 0.0, -2.0],
                ..Default::default()
            },
            acoustics: VoiceAcoustics {
                enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        audio.control().play(clip.clone(), options).unwrap();
    }
    let mut output = [0.0; 480];
    let mut due = Instant::now();
    loop {
        audio.mix(&mut output).unwrap();
        due += PERIOD;
        let now = Instant::now();
        let late = now > due;
        counts.fetch_add(1 + u64::from(late) * MISS, Ordering::Relaxed);
        if late {
            due = now;
        }
        if stop.recv_timeout(due - now) != Err(RecvTimeoutError::Timeout) {
            break;
        }
    }
}

fn backend(variant: Variant) -> GpuBackend {
    let gpu = GpuBackend::compute(GpuOptions {
        readback_timeout_ms: 10_000,
        ..Default::default()
    });
    match variant {
        Variant::Baseline => gpu,
        Variant::Candidate => gpu.with_buffer_reuse(),
    }
}

fn replay(full: bool, counts: &AtomicU64) -> Result<String, String> {
    let mut gpu = backend(Variant::Baseline);
    gpu.initialize().map_err(|e| e.to_string())?;
    let info = gpu.info();
    drop(gpu);
    let frames = if full { 120 } else { 8 };
    let workload = format!("hall compute, full={full}, 8 looped voices at 48 kHz");
    let mut conditions = Conditions::new(&workload, hall::SEED, [0; 2], "sliding door");
    conditions.device = info.adapter.clone();
    conditions.driver = info.driver.clone();
    let measured = RefCell::new(Vec::new());
    let records = &measured;
    let report = compare(conditions, frames, |variant| {
        let (mut world, door) = hall::hall(full);
        let mut gpu = backend(variant);
        gpu.initialize().expect("compute tier became unavailable");
        assert_eq!(gpu.info(), info);
        gpu.sync_world(&world).expect("upload hall");
        let mut output = Vec::new();
        let mut before = 0;
        move |index| {
            if index == 0 {
                before = counts.load(Ordering::Relaxed);
            }
            let (settings, jobs) = hall::frame(&mut world, door, index, full);
            let allocated = gpu.dispatch_buffer_allocations();
            let start = Instant::now();
            let stats = gpu.trace(&world, &settings, &jobs, &mut output).unwrap();
            let elapsed = start.elapsed();
            if index + 1 == frames {
                let delta = counts.load(Ordering::Relaxed) - before;
                records.borrow_mut().push(delta);
            }
            Sample {
                state: digest(&output),
                audio_ns: u64::try_from(elapsed.as_nanos()).ok(),
                allocations: Some(gpu.dispatch_buffer_allocations() - allocated),
                work: Some(stats.segments),
                ..Sample::default()
            }
        }
    })?;
    let extra = report
        .runs
        .iter()
        .zip(measured.into_inner().into_iter().skip(2))
        .map(|(run, count)| {
            let times = run.frames.iter().map(|f| f.sample.audio_ns.unwrap());
            let mut ns: Vec<_> = times.collect();
            ns.sort_unstable();
            let p95 = ns[(95 * ns.len()).div_ceil(100) - 1];
            let blocks = count % MISS;
            let misses = count / MISS;
            let timing = format!(r#""turnaround_p95_ns":{p95}"#);
            format!(r#"{{{timing},"mixer_blocks":{blocks},"deadline_misses":{misses}}}"#)
        })
        .collect::<Vec<_>>()
        .join(",");
    let json = report.json().map_err(|e| e.to_string())?;
    Ok(format!(r#"{{"replay":{json},"audio_runs":[{extra}]}}"#))
}

fn main() -> Result<(), String> {
    let full = std::env::args().any(|arg| arg == "--full");
    let counts = AtomicU64::new(0);
    let json = std::thread::scope(|scope| {
        let (stop, receiver) = sync_channel(0);
        scope.spawn(|| mix(receiver, &counts));
        let result = replay(full, &counts);
        drop(stop);
        result
    })?;
    println!("{json}");
    Ok(())
}
