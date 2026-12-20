//! Frame-time benchmark of the thread-affinity modes.
//!
//! Three scenes, each run for every mode in a fresh process (the task pools are
//! process-global):
//!
//! * `compute`: 100,000 entities with four `f32` components and four systems, each
//!   iterating one component with `par_iter_mut` (16 rounds of trigonometry per
//!   entity). The working set fits in cache, so it measures core throughput.
//! * `memory`: 2,000,000 entities with four 64-byte components (512 MiB, far beyond
//!   any L3) and four systems doing light arithmetic over every component. It
//!   measures memory bandwidth and cache pressure.
//! * `game`: a representative frame. An exclusive system does about 1 ms of serial
//!   work on the main thread, then the four `compute` systems run over 50,000
//!   entities. Meanwhile background tasks of 0.5 to 2 ms keep every async-compute and
//!   IO pool thread busy (each finished task submits its successor), and a dedicated
//!   `std::thread` ticks every 5.333 ms (an audio-like cadence) doing 0.3 ms of fixed
//!   work, counting ticks that finish after their deadline (the next tick's release).
//!
//! Work amounts are in calibrated units (one 16-round trigonometry call): the parent
//! measures units per millisecond once, on its own thread, and passes the figure to
//! every child, so every mode does the same work.
//!
//! Each scene runs 200 warm-up frames, then the timed frames (10,000 for `compute`,
//! 1,000 for `memory`, 5,000 for `game`; override with `ENGINE_CPU_BENCH_FRAMES`).
//! `ENGINE_CPU_BENCH_REPS` (default 3) repetitions run interleaved: repetition 1 of
//! every scene and mode, then repetition 2, and so on. `ENGINE_CPU_BENCH_SCENES`
//! (comma-separated, default all) picks the scenes. The parent prints every run, then
//! per scene and mode the median and the min..max spread. Run with
//! `cargo test --release -p engine-cpu --test frame_bench -- --ignored --nocapture bench_modes`.

mod bench_support;

use bench_support::*;
use bevy_ecs::prelude::*;
use engine_cpu::{AffinityMode, start_up};
use std::{path::Path, process::Command, sync::atomic::Ordering, time::Instant};

const COMPUTE_ENTITIES: usize = 100_000;
const MEMORY_ENTITIES: usize = 2_000_000;
const COMPUTE_FRAMES: usize = 10_000;
const MEMORY_FRAMES: usize = 1_000;
const GAME_FRAMES: usize = 5_000;
const SCENES: [&str; 3] = ["compute", "memory", "game"];
const MODE_VAR: &str = "ENGINE_CPU_BENCH_MODE";
const SCENE_VAR: &str = "ENGINE_CPU_BENCH_SCENE";
const SCENES_VAR: &str = "ENGINE_CPU_BENCH_SCENES";
const MODES: [&str; 6] = [
    "auto",
    "all",
    "performance",
    "efficiency",
    "physical",
    "count(4)",
];

/// One cache line of data per component, so the memory scene streams 512 MiB a frame.
#[derive(Component)]
struct WideA([f32; 16]);
#[derive(Component)]
struct WideB([f32; 16]);
#[derive(Component)]
struct WideC([f32; 16]);
#[derive(Component)]
struct WideD([f32; 16]);

fn stream(values: &mut [f32; 16]) {
    for value in values {
        *value = *value * 0.999_9 + 0.000_1;
    }
}

fn wide_a(mut query: Query<&mut WideA>) {
    query.par_iter_mut().for_each(|mut c| stream(&mut c.0));
}
fn wide_b(mut query: Query<&mut WideB>) {
    query.par_iter_mut().for_each(|mut c| stream(&mut c.0));
}
fn wide_c(mut query: Query<&mut WideC>) {
    query.par_iter_mut().for_each(|mut c| stream(&mut c.0));
}
fn wide_d(mut query: Query<&mut WideD>) {
    query.par_iter_mut().for_each(|mut c| stream(&mut c.0));
}

/// A scene ready to run: world, schedule and default timed frames.
struct Scene {
    world: World,
    schedule: Schedule,
    frames: usize,
}

/// Builds the world and schedule for a scene.
fn scene(name: &str, units_per_ms: u64) -> Scene {
    let mut world = World::new();
    let mut schedule = Schedule::default();
    let frames = match name {
        "compute" => {
            for index in 0..COMPUTE_ENTITIES {
                let value = index as f32 * 0.001;
                world.spawn((A(value), B(value), C(value), D(value)));
            }
            schedule.add_systems((system_a, system_b, system_c, system_d));
            COMPUTE_FRAMES
        }
        "memory" => {
            for index in 0..MEMORY_ENTITIES {
                let row = [index as f32 * 0.001; 16];
                world.spawn((WideA(row), WideB(row), WideC(row), WideD(row)));
            }
            schedule.add_systems((wide_a, wide_b, wide_c, wide_d));
            MEMORY_FRAMES
        }
        "game" => {
            for index in 0..GAME_ENTITIES {
                let value = index as f32 * 0.001;
                world.spawn((A(value), B(value), C(value), D(value)));
            }
            world.insert_resource(SerialWork(units_for(units_per_ms, SERIAL_MICROS)));
            schedule.add_systems((serial_main, (system_a, system_b, system_c, system_d)).chain());
            GAME_FRAMES
        }
        other => panic!("unknown scene {other}"),
    };
    Scene {
        world,
        schedule,
        frames,
    }
}

/// Child process: set up the pools for one mode and time one scene.
#[test]
#[ignore = "benchmark child; started by bench_modes"]
fn bench_child() {
    let Ok(mode) = std::env::var(MODE_VAR) else {
        return;
    };
    let scene_name = std::env::var(SCENE_VAR).unwrap_or_else(|_| "compute".to_owned());
    let mode: AffinityMode = mode.parse().expect("mode");
    let units_per_ms = std::env::var(UNITS_VAR)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(calibrate);
    let report = start_up(mode);
    let Scene {
        mut world,
        mut schedule,
        frames: default_frames,
    } = scene(&scene_name, units_per_ms);
    let game = (scene_name == "game").then(|| start_game_load(units_per_ms));
    let timed = env_or(FRAMES_VAR, default_frames);
    let mut frames = Vec::with_capacity(timed);
    for frame in 0..WARM_UP + timed {
        if frame == WARM_UP
            && let Some((load, _)) = &game
        {
            load.measuring.store(true, Ordering::Relaxed);
        }
        let started = Instant::now();
        schedule.run(&mut world);
        if frame >= WARM_UP {
            frames.push(started.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let game_fields = match game {
        Some((load, thread)) => {
            load.measuring.store(false, Ordering::Relaxed);
            load.stop.store(true, Ordering::Relaxed);
            thread.join().expect("cadence thread");
            format!(
                "{}|{}|{:.3}|{}",
                load.missed.load(Ordering::Relaxed),
                load.ticks.load(Ordering::Relaxed),
                load.worst_late_micros.load(Ordering::Relaxed) as f64 / 1000.0,
                load.background_done.load(Ordering::Relaxed),
            )
        }
        None => "-|-|-|-".to_owned(),
    };
    let mean = frames.iter().sum::<f64>() / frames.len() as f64;
    frames.sort_by(|a, b| b.total_cmp(a));
    let low_1 = slowest_mean(&frames, 100);
    let low_01 = slowest_mean(&frames, 1000);
    let compute = report
        .plan
        .compute_threads()
        .map_or_else(|| "default".to_owned(), |n| n.to_string());
    println!("BENCH|{scene_name}|{mode}|{compute}|{mean:.3}|{low_1:.3}|{low_01:.3}|{game_fields}");
}

/// The `game` scene's extra results for one run.
#[derive(Clone, Copy)]
struct GameResult {
    /// Cadence ticks that finished after their deadline.
    missed: u64,
    ticks: u64,
    /// Worst lateness of a missed tick, ms.
    worst_late_ms: f64,
    /// Background tasks finished during the timed frames.
    background: u64,
}

/// One child's result.
struct Run {
    scene: String,
    mode: String,
    threads: String,
    mean: f64,
    low_1: f64,
    low_01: f64,
    game: Option<GameResult>,
}

fn parse_run(line: &str) -> Run {
    let fields: Vec<&str> = line.split('|').collect();
    let float = |index: usize| -> f64 { fields[index].parse().expect("benchmark field") };
    let integer = |index: usize| -> u64 { fields[index].parse().expect("benchmark field") };
    let game = (fields[6] != "-").then(|| GameResult {
        missed: integer(6),
        ticks: integer(7),
        worst_late_ms: float(8),
        background: integer(9),
    });
    Run {
        scene: fields[0].to_owned(),
        mode: fields[1].to_owned(),
        threads: fields[2].to_owned(),
        mean: float(3),
        low_1: float(4),
        low_01: float(5),
        game,
    }
}

fn run_child(exe: &Path, scene: &str, mode: &str, units_per_ms: u64) -> Run {
    let output = Command::new(exe)
        .args([
            "bench_child",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(MODE_VAR, mode)
        .env(SCENE_VAR, scene)
        .env(UNITS_VAR, units_per_ms.to_string())
        .output()
        .expect("benchmark child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find_map(|line| line.split_once("BENCH|").map(|(_, rest)| rest))
        .unwrap_or_else(|| {
            panic!(
                "{scene} {mode}: no result\n{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    parse_run(line)
}

fn run_row(rep: usize, run: &Run) -> String {
    let game = run.game.map_or_else(
        || "- | - | -".to_owned(),
        |game| {
            format!(
                "{}/{} | {:.2} | {}",
                game.missed, game.ticks, game.worst_late_ms, game.background
            )
        },
    );
    format!(
        "| {rep} | {} | {} | {} | {:.3} | {:.3} | {:.3} | {game} |",
        run.scene, run.mode, run.threads, run.mean, run.low_1, run.low_01
    )
}

fn print_summary(runs: &[Run], scenes: &[String]) {
    for scene_name in scenes {
        println!("\n{scene_name} scene: median (min..max) over repetitions");
        println!(
            "| mode | compute threads | mean ms | 1% low ms | 0.1% low ms | missed deadlines | worst late ms | background tasks |"
        );
        println!("| --- | --- | --- | --- | --- | --- | --- | --- |");
        for mode in MODES {
            let rows: Vec<&Run> = runs
                .iter()
                .filter(|run| &run.scene == scene_name && run.mode == mode)
                .collect();
            let Some(first) = rows.first() else {
                continue;
            };
            let cell = |pick: fn(&Run) -> Option<f64>| {
                spread(rows.iter().filter_map(|run| pick(run)).collect())
            };
            println!(
                "| {mode} | {} | {} | {} | {} | {} | {} | {} |",
                first.threads,
                cell(|run| Some(run.mean)),
                cell(|run| Some(run.low_1)),
                cell(|run| Some(run.low_01)),
                cell(|run| run.game.map(|game| game.missed as f64)),
                cell(|run| run.game.map(|game| game.worst_late_ms)),
                cell(|run| run.game.map(|game| game.background as f64)),
            );
        }
    }
}

/// Parent: run every mode of every scene in a fresh process, repetitions
/// interleaved, and print every run and a per-mode summary.
#[test]
#[ignore = "benchmark; run in release with --ignored --nocapture"]
fn bench_modes() {
    let exe = std::env::current_exe().expect("test binary");
    let reps = env_or(REPS_VAR, DEFAULT_REPS).max(1);
    let scenes: Vec<String> = std::env::var(SCENES_VAR).map_or_else(
        |_| SCENES.iter().map(|&scene| scene.to_owned()).collect(),
        |list| {
            list.split(',')
                .map(|scene| scene.trim().to_owned())
                .filter(|scene| !scene.is_empty())
                .collect()
        },
    );
    let units_per_ms = calibrate();
    println!("calibration: {units_per_ms} work units per ms; {reps} repetitions");
    println!(
        "\n| rep | scene | mode | compute threads | mean ms | 1% low ms | 0.1% low ms | missed/ticks | worst late ms | background tasks |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    let mut runs = Vec::new();
    for rep in 1..=reps {
        for scene_name in &scenes {
            for mode in MODES {
                let run = run_child(&exe, scene_name, mode, units_per_ms);
                println!("{}", run_row(rep, &run));
                runs.push(run);
            }
        }
    }
    print_summary(&runs, &scenes);
}
