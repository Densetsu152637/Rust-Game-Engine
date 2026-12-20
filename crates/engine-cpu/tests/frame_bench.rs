//! Frame-time benchmark of the thread-affinity modes.
//!
//! Two scenes, each run for every mode in a fresh process (the task pools are
//! process-global):
//!
//! * `compute`: 100,000 entities with four `f32` components and four systems, each
//!   iterating one component with `par_iter_mut` (16 rounds of trigonometry per
//!   entity). The working set fits in cache, so it measures core throughput.
//! * `memory`: 2,000,000 entities with four 64-byte components (512 MiB, far beyond
//!   any L3) and four systems doing light arithmetic over every component. It
//!   measures memory bandwidth and cache pressure.
//!
//! Each scene runs 200 warm-up frames, then the timed frames (10,000 for `compute`,
//! 1,000 for `memory`; override with `ENGINE_CPU_BENCH_FRAMES`). Run with
//! `cargo test --release -p engine-cpu --test frame_bench -- --ignored --nocapture bench_modes`.

use bevy_ecs::prelude::*;
use engine_cpu::{AffinityMode, start_up};
use std::{process::Command, time::Instant};

const COMPUTE_ENTITIES: usize = 100_000;
const MEMORY_ENTITIES: usize = 2_000_000;
const WARM_UP: usize = 200;
const COMPUTE_FRAMES: usize = 10_000;
const MEMORY_FRAMES: usize = 1_000;
const MODE_VAR: &str = "ENGINE_CPU_BENCH_MODE";
const SCENE_VAR: &str = "ENGINE_CPU_BENCH_SCENE";
const FRAMES_VAR: &str = "ENGINE_CPU_BENCH_FRAMES";
const MODES: [&str; 6] = [
    "auto",
    "all",
    "performance",
    "efficiency",
    "physical",
    "count(4)",
];

#[derive(Component)]
struct A(f32);
#[derive(Component)]
struct B(f32);
#[derive(Component)]
struct C(f32);
#[derive(Component)]
struct D(f32);

/// One cache line of data per component, so the memory scene streams 512 MiB a frame.
#[derive(Component)]
struct WideA([f32; 16]);
#[derive(Component)]
struct WideB([f32; 16]);
#[derive(Component)]
struct WideC([f32; 16]);
#[derive(Component)]
struct WideD([f32; 16]);

fn churn(value: f32) -> f32 {
    let mut x = value;
    for round in 0..16 {
        x = (x + round as f32).sin() * 0.5 + x.cos() * 0.5;
    }
    x
}

fn stream(values: &mut [f32; 16]) {
    for value in values {
        *value = *value * 0.999_9 + 0.000_1;
    }
}

fn system_a(mut query: Query<&mut A>) {
    query.par_iter_mut().for_each(|mut c| c.0 = churn(c.0));
}
fn system_b(mut query: Query<&mut B>) {
    query.par_iter_mut().for_each(|mut c| c.0 = churn(c.0));
}
fn system_c(mut query: Query<&mut C>) {
    query.par_iter_mut().for_each(|mut c| c.0 = churn(c.0));
}
fn system_d(mut query: Query<&mut D>) {
    query.par_iter_mut().for_each(|mut c| c.0 = churn(c.0));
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

/// Builds the world and schedule for a scene and returns its default timed frames.
fn scene(name: &str) -> (World, Schedule, usize) {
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
        other => panic!("unknown scene {other}"),
    };
    (world, schedule, frames)
}

/// Mean of the slowest `share` of frames (frames sorted slowest first).
fn slowest_mean(sorted: &[f64], share: usize) -> f64 {
    let count = (sorted.len() / share).max(1);
    sorted[..count].iter().sum::<f64>() / count as f64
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
    let report = start_up(mode);
    let (mut world, mut schedule, default_frames) = scene(&scene_name);
    let timed = std::env::var(FRAMES_VAR)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default_frames);
    let mut frames = Vec::with_capacity(timed);
    for frame in 0..WARM_UP + timed {
        let started = Instant::now();
        schedule.run(&mut world);
        if frame >= WARM_UP {
            frames.push(started.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let mean = frames.iter().sum::<f64>() / frames.len() as f64;
    frames.sort_by(|a, b| b.total_cmp(a));
    let low_1 = slowest_mean(&frames, 100);
    let low_01 = slowest_mean(&frames, 1000);
    let compute = report
        .plan
        .compute_threads()
        .map_or_else(|| "default".to_owned(), |n| n.to_string());
    println!("BENCH|{scene_name}|{mode}|{compute}|{mean:.3}|{low_1:.3}|{low_01:.3}");
}

/// Parent: run every mode of every scene in a fresh process and print the tables.
#[test]
#[ignore = "benchmark; run in release with --ignored --nocapture"]
fn bench_modes() {
    let exe = std::env::current_exe().expect("test binary");
    for scene_name in ["compute", "memory"] {
        println!("\n{scene_name} scene");
        println!("| mode | compute threads | mean ms | 1% low ms | 0.1% low ms |");
        println!("| --- | --- | --- | --- | --- |");
        for mode in MODES {
            let output = Command::new(&exe)
                .args([
                    "bench_child",
                    "--exact",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(MODE_VAR, mode)
                .env(SCENE_VAR, scene_name)
                .output()
                .expect("benchmark child");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let line = stdout
                .lines()
                .find_map(|line| line.split_once("BENCH|").map(|(_, rest)| rest))
                .unwrap_or_else(|| panic!("{scene_name} {mode}: no result\n{stdout}"));
            let fields: Vec<&str> = line.split('|').collect();
            println!(
                "| {} | {} | {} | {} | {} |",
                fields[1], fields[2], fields[3], fields[4], fields[5]
            );
        }
    }
}
