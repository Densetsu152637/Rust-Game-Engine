//! Compare pooled and fresh compute dispatches while an offline mixer runs.

#[path = "../tests/common/mod.rs"]
mod common;
#[path = "../tests/common/hall.rs"]
mod hall;

use engine_acoustics::{EnergyHistogram, PropagationBackend};
use engine_acoustics_gpu::{GpuBackend, GpuOptions};
use engine_audio::acoustic::VoiceAcoustics;
use engine_audio::{AudioConfig, AudioEngine, Clip, PlayOptions, SpatialOptions};
use engine_replay::{Conditions, Report, Sample, Variant, compare};
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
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
// Over 80 minutes at 5 ms per block. Fail instead of dropping deadlines.
const MAX_BLOCKS: usize = 1_000_000;

struct Block {
    deadline: Instant,
    finished: Instant,
}

fn deadlines(window: Range<Instant>, history: &[Block]) -> (usize, usize) {
    let first = history.partition_point(|block| block.deadline < window.start);
    let end = history.partition_point(|block| block.deadline < window.end);
    let blocks = &history[first..end];
    let misses = blocks.iter().filter(|b| b.finished > b.deadline).count();
    (blocks.len(), misses)
}

fn mix(stop: Receiver<()>) -> Vec<Block> {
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
    let mut history = Vec::with_capacity(MAX_BLOCKS);
    let mut due = Instant::now();
    let mut stopping = false;
    loop {
        audio.mix(&mut output).unwrap();
        due += PERIOD;
        let finished = Instant::now();
        assert!(history.len() < MAX_BLOCKS, "mixer history exhausted");
        history.push(Block {
            deadline: due,
            finished,
        });
        due = due.max(finished);
        if stopping {
            break;
        }
        let wait = due.saturating_duration_since(Instant::now());
        if stop.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
            // A scheduler stall during the wait can leave one block overdue.
            stopping = true;
            if due + PERIOD >= Instant::now() {
                break;
            }
        }
    }
    history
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

fn replay(full: bool) -> Result<(Report, Vec<Range<Instant>>), String> {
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
        let mut before = Instant::now();
        move |index| {
            if index == 0 {
                before = Instant::now();
            }
            let (settings, jobs) = hall::frame(&mut world, door, index, full);
            let allocated = gpu.dispatch_buffer_allocations();
            let start = Instant::now();
            let stats = gpu.trace(&world, &settings, &jobs, &mut output).unwrap();
            let elapsed = start.elapsed();
            if index + 1 == frames {
                records.borrow_mut().push(before..Instant::now());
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
    Ok((report, measured.into_inner()))
}

fn main() -> Result<(), String> {
    let full = std::env::args().any(|arg| arg == "--full");
    let (result, history) = std::thread::scope(|scope| {
        let (stop, receiver) = sync_channel(0);
        let mixer = scope.spawn(|| mix(receiver));
        let result = replay(full);
        drop(stop);
        (result, mixer.join().expect("offline mixer failed"))
    });
    let (report, windows) = result?;
    let extra = report
        .runs
        .iter()
        .zip(windows.into_iter().skip(2))
        .map(|(run, window)| {
            let times = run.frames.iter().map(|f| f.sample.audio_ns.unwrap());
            let mut ns: Vec<_> = times.collect();
            ns.sort_unstable();
            let p95 = ns[(95 * ns.len()).div_ceil(100) - 1];
            let (blocks, misses) = deadlines(window, &history);
            let timing = format!(r#""turnaround_p95_ns":{p95}"#);
            format!(r#"{{{timing},"mixer_blocks":{blocks},"deadline_misses":{misses}}}"#)
        })
        .collect::<Vec<_>>()
        .join(",");
    let json = report.json().map_err(|e| e.to_string())?;
    println!(r#"{{"replay":{json},"audio_runs":[{extra}]}}"#);
    Ok(())
}

#[test]
fn stalled_block_belongs_to_the_run_containing_its_deadline() {
    let start = Instant::now() + PERIOD;
    let end = start + PERIOD * 2;
    let history = [
        Block {
            deadline: start - PERIOD,
            finished: start,
        },
        Block {
            deadline: start + PERIOD,
            finished: end + PERIOD,
        },
    ];
    assert_eq!(deadlines(start..end, &history), (1, 1));
    assert_eq!(deadlines(end..end + PERIOD * 2, &history), (0, 0));
}
