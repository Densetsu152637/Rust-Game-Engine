//! Phased frame benchmark: adaptive `auto` against `all` on a load that changes.
//!
//! One process per mode runs phases of `ENGINE_CPU_BENCH_PHASE_SECS` (default 5)
//! seconds, `ENGINE_CPU_BENCH_PHASES` (default 6) of them, alternating:
//!
//! * `compute`: the four `par_iter_mut` systems over 50,000 entities, nothing else.
//! * `game`: the frame benchmark's `game` scene: about 1 ms of serial main-thread
//!   work, then the same four systems, while background chains keep every IO and
//!   async-compute thread busy and an audio-like thread ticks every 5.333 ms.
//!
//! Every frame calls `engine_cpu::frame_tick`, so adaptive `auto` sees the load
//! change. Each phase reports its frame mean and 1% low, background tasks finished,
//! cadence misses, and the profile, switch count, parked workers and last background
//! utilization sample at its end.
//! `ENGINE_CPU_BENCH_FRAMES`, when set, caps the frames of a phase (a smoke run).
//!
//! Modes (`ENGINE_CPU_BENCH_PHASED_MODES`, comma-separated, default
//! `auto,auto-noparking,all`): `auto` (parking on, hints off), `auto-noparking`,
//! `auto-ideal` (ideal-CPU hints on), `auto-noparking-ideal`, `all`, or any mode
//! name `start_up` accepts. `ENGINE_CPU_BENCH_REPS` (default 3) repetitions run
//! interleaved. Run with
//! `cargo test --release -p engine-cpu --test phased_bench -- --ignored --nocapture bench_phased`.

mod bench_support;

use bench_support::*;
use bevy_ecs::prelude::*;
use engine_cpu::{AffinityMode, IDEAL_CPU_ENV, PARKING_ENV, adaptive_status, frame_tick, start_up};
use std::{
    process::Command,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const LABEL_VAR: &str = "ENGINE_CPU_BENCH_PHASED_LABEL";
const MODES_VAR: &str = "ENGINE_CPU_BENCH_PHASED_MODES";
const PHASE_SECS_VAR: &str = "ENGINE_CPU_BENCH_PHASE_SECS";
const PHASES_VAR: &str = "ENGINE_CPU_BENCH_PHASES";
const DEFAULT_MODES: &str = "auto,auto-noparking,all";
const DEFAULT_PHASE_SECS: f64 = 5.0;
const DEFAULT_PHASES: usize = 6;

/// The affinity mode and the controller switches (parking, ideal CPU) of a label.
fn parse_label(label: &str) -> (AffinityMode, bool, bool) {
    match label {
        "auto" => (AffinityMode::Auto, true, false),
        "auto-noparking" => (AffinityMode::Auto, false, false),
        "auto-ideal" => (AffinityMode::Auto, true, true),
        "auto-noparking-ideal" => (AffinityMode::Auto, false, true),
        other => (other.parse().expect("mode"), true, false),
    }
}

/// Results of one phase.
struct Phase {
    label: String,
    index: usize,
    kind: String,
    frames: usize,
    mean: f64,
    low_1: f64,
    background: u64,
    missed: u64,
    ticks: u64,
    profile: String,
    switches: String,
    parked: String,
    /// The controller's last background-utilization sample.
    utilization: String,
}

impl Phase {
    fn line(&self) -> String {
        format!(
            "PHASE|{}|{}|{}|{}|{:.3}|{:.3}|{}|{}|{}|{}|{}|{}|{}",
            self.label,
            self.index,
            self.kind,
            self.frames,
            self.mean,
            self.low_1,
            self.background,
            self.missed,
            self.ticks,
            self.profile,
            self.switches,
            self.parked,
            self.utilization
        )
    }

    fn parse(line: &str) -> Self {
        let f: Vec<&str> = line.split('|').collect();
        let number = |i: usize| -> u64 { f[i].parse().expect("phase field") };
        let float = |i: usize| -> f64 { f[i].parse().expect("phase field") };
        Self {
            label: f[0].to_owned(),
            index: number(1) as usize,
            kind: f[2].to_owned(),
            frames: number(3) as usize,
            mean: float(4),
            low_1: float(5),
            background: number(6),
            missed: number(7),
            ticks: number(8),
            profile: f[9].to_owned(),
            switches: f[10].to_owned(),
            parked: f[11].to_owned(),
            utilization: f[12].to_owned(),
        }
    }
}

/// Run frames of `schedule` until the phase time (or the frame cap) is up.
fn run_phase(
    world: &mut World,
    schedule: &mut Schedule,
    length: Duration,
    cap: Option<usize>,
) -> Vec<f64> {
    let mut frames = Vec::new();
    let started = Instant::now();
    while started.elapsed() < length && cap.is_none_or(|cap| frames.len() < cap) {
        frame_tick();
        let frame = Instant::now();
        schedule.run(world);
        frames.push(frame.elapsed().as_secs_f64() * 1000.0);
    }
    frames
}

fn compute_schedule() -> Schedule {
    let mut schedule = Schedule::default();
    schedule.add_systems((system_a, system_b, system_c, system_d));
    schedule
}

fn game_schedule() -> Schedule {
    let mut schedule = Schedule::default();
    schedule.add_systems((serial_main, (system_a, system_b, system_c, system_d)).chain());
    schedule
}

/// Child process: set up the pools for one label and run every phase.
#[test]
#[ignore = "benchmark child; started by bench_phased"]
fn phased_child() {
    let Ok(label) = std::env::var(LABEL_VAR) else {
        return;
    };
    let (mode, _, _) = parse_label(&label);
    let units_per_ms = match env_or(UNITS_VAR, 0_u64) {
        0 => calibrate(),
        given => given,
    };
    start_up(mode);
    let mut world = World::new();
    for index in 0..GAME_ENTITIES {
        let value = index as f32 * 0.001;
        world.spawn((A(value), B(value), C(value), D(value)));
    }
    world.insert_resource(SerialWork(units_for(units_per_ms, SERIAL_MICROS)));
    let (mut compute, mut game) = (compute_schedule(), game_schedule());
    let length = Duration::from_secs_f64(env_or(PHASE_SECS_VAR, DEFAULT_PHASE_SECS));
    let cap = std::env::var(FRAMES_VAR)
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok());
    for _ in 0..WARM_UP {
        frame_tick();
        compute.run(&mut world);
    }
    for index in 0..env_or(PHASES_VAR, DEFAULT_PHASES) {
        let is_game = index % 2 == 1;
        let load = is_game.then(|| {
            let (load, thread) = start_game_load(units_per_ms);
            load.measuring.store(true, Ordering::Relaxed);
            (load, thread)
        });
        let schedule = if is_game { &mut game } else { &mut compute };
        let mut frames = run_phase(&mut world, schedule, length, cap);
        let (background, missed, ticks) = load.map_or((0, 0, 0), |(load, thread)| {
            load.measuring.store(false, Ordering::Relaxed);
            load.stop.store(true, Ordering::Relaxed);
            thread.join().expect("cadence thread");
            (
                load.background_done.load(Ordering::Relaxed),
                load.missed.load(Ordering::Relaxed),
                load.ticks.load(Ordering::Relaxed),
            )
        });
        let status = adaptive_status();
        let mean = frames.iter().sum::<f64>() / frames.len().max(1) as f64;
        frames.sort_by(|a, b| b.total_cmp(a));
        let phase = Phase {
            label: label.clone(),
            index,
            kind: if is_game { "game" } else { "compute" }.to_owned(),
            frames: frames.len(),
            mean,
            low_1: if frames.is_empty() {
                0.0
            } else {
                slowest_mean(&frames, 100)
            },
            background,
            missed,
            ticks,
            profile: status.map_or_else(|| "-".to_owned(), |s| s.profile.to_string()),
            switches: status.map_or_else(|| "-".to_owned(), |s| s.switches.to_string()),
            parked: status.map_or_else(|| "-".to_owned(), |s| s.parked.to_string()),
            utilization: status.map_or_else(|| "-".to_owned(), |s| format!("{:.2}", s.background)),
        };
        println!("{}", phase.line());
    }
}

fn run_child(exe: &std::path::Path, label: &str, units_per_ms: u64) -> Vec<Phase> {
    let (_, parking, ideal) = parse_label(label);
    let output = Command::new(exe)
        .args([
            "phased_child",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(LABEL_VAR, label)
        .env(UNITS_VAR, units_per_ms.to_string())
        .env(PARKING_ENV, if parking { "on" } else { "off" })
        .env(IDEAL_CPU_ENV, if ideal { "on" } else { "off" })
        .output()
        .expect("benchmark child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let phases: Vec<Phase> = stdout
        .lines()
        .filter_map(|line| {
            line.split_once("PHASE|")
                .map(|(_, rest)| Phase::parse(rest))
        })
        .collect();
    assert!(
        !phases.is_empty(),
        "{label}: no result\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    phases
}

fn print_summary(phases: &[Phase], labels: &[String]) {
    println!("\nper label and phase kind: median (min..max) over phases and repetitions");
    println!("| label | phase | mean ms | 1% low ms | background tasks | missed deadlines |");
    println!("| --- | --- | --- | --- | --- | --- |");
    for label in labels {
        for kind in ["compute", "game"] {
            let rows: Vec<&Phase> = phases
                .iter()
                .filter(|p| &p.label == label && p.kind == kind)
                .collect();
            if rows.is_empty() {
                continue;
            }
            let cell = |pick: fn(&Phase) -> f64| spread(rows.iter().map(|p| pick(p)).collect());
            println!(
                "| {label} | {kind} | {} | {} | {} | {} |",
                cell(|p| p.mean),
                cell(|p| p.low_1),
                cell(|p| p.background as f64),
                cell(|p| p.missed as f64),
            );
        }
    }
}

/// Parent: run every label in a fresh process, repetitions interleaved, and print
/// every phase and a per-label summary.
#[test]
#[ignore = "benchmark; run in release with --ignored --nocapture"]
fn bench_phased() {
    let exe = std::env::current_exe().expect("test binary");
    let reps = env_or(REPS_VAR, DEFAULT_REPS).max(1);
    let labels: Vec<String> = std::env::var(MODES_VAR)
        .unwrap_or_else(|_| DEFAULT_MODES.to_owned())
        .split(',')
        .map(|label| label.trim().to_owned())
        .filter(|label| !label.is_empty())
        .collect();
    let units_per_ms = calibrate();
    println!("calibration: {units_per_ms} work units per ms; {reps} repetitions");
    println!(
        "\n| rep | label | phase | kind | frames | mean ms | 1% low ms | background tasks | missed/ticks | profile at end | switches | parked | background utilization |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    let mut all = Vec::new();
    for rep in 1..=reps {
        for label in &labels {
            for phase in run_child(&exe, label, units_per_ms) {
                println!(
                    "| {rep} | {} | {} | {} | {} | {:.3} | {:.3} | {} | {}/{} | {} | {} | {} | {} |",
                    phase.label,
                    phase.index,
                    phase.kind,
                    phase.frames,
                    phase.mean,
                    phase.low_1,
                    phase.background,
                    phase.missed,
                    phase.ticks,
                    phase.profile,
                    phase.switches,
                    phase.parked,
                    phase.utilization
                );
                all.push(phase);
            }
        }
    }
    print_summary(&all, &labels);
}
