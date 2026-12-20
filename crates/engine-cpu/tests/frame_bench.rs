//! Frame-time benchmark of the thread-affinity modes.
//!
//! Scene: 100,000 entities with four components and four systems, each iterating
//! one component with `par_iter_mut` (16 rounds of trigonometry per entity); the
//! systems touch disjoint components, so the executor also runs them side by side.
//! 200 warm-up frames, then 2,000 timed frames. Each mode runs in a fresh process
//! (the task pools are process-global). Run with
//! `cargo test --release -p engine-cpu --test frame_bench -- --ignored --nocapture bench_modes`.

use bevy_ecs::prelude::*;
use engine_cpu::{AffinityMode, start_up};
use std::{process::Command, time::Instant};

const ENTITIES: usize = 100_000;
const WARM_UP: usize = 200;
const FRAMES: usize = 2_000;
const MODE_VAR: &str = "ENGINE_CPU_BENCH_MODE";

#[derive(Component)]
struct A(f32);
#[derive(Component)]
struct B(f32);
#[derive(Component)]
struct C(f32);
#[derive(Component)]
struct D(f32);

fn churn(value: f32) -> f32 {
    let mut x = value;
    for round in 0..16 {
        x = (x + round as f32).sin() * 0.5 + x.cos() * 0.5;
    }
    x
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

/// Child process: set up the pools for one mode and time the scene.
#[test]
#[ignore = "benchmark child; started by bench_modes"]
fn bench_child() {
    let Ok(mode) = std::env::var(MODE_VAR) else {
        return;
    };
    let mode: AffinityMode = mode.parse().expect("mode");
    let report = start_up(mode);
    let mut world = World::new();
    for index in 0..ENTITIES {
        let value = index as f32 * 0.001;
        world.spawn((A(value), B(value), C(value), D(value)));
    }
    let mut schedule = Schedule::default();
    schedule.add_systems((system_a, system_b, system_c, system_d));
    let mut frames = Vec::with_capacity(FRAMES);
    for frame in 0..WARM_UP + FRAMES {
        let started = Instant::now();
        schedule.run(&mut world);
        if frame >= WARM_UP {
            frames.push(started.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let mean = frames.iter().sum::<f64>() / frames.len() as f64;
    frames.sort_by(|a, b| b.total_cmp(a));
    let worst = &frames[..FRAMES / 100];
    let low = worst.iter().sum::<f64>() / worst.len() as f64;
    let compute = report
        .plan
        .compute_threads()
        .map_or_else(|| "default".to_owned(), |n| n.to_string());
    println!("BENCH|{mode}|{compute}|{mean:.3}|{low:.3}");
}

/// Parent: run every mode in a fresh process and print the table.
#[test]
#[ignore = "benchmark; run in release with --ignored --nocapture"]
fn bench_modes() {
    let exe = std::env::current_exe().expect("test binary");
    println!("| mode | compute threads | mean ms | 1% low ms |");
    println!("| --- | --- | --- | --- |");
    for mode in [
        "auto",
        "all",
        "performance",
        "efficiency",
        "physical",
        "count(4)",
    ] {
        let output = Command::new(&exe)
            .args([
                "bench_child",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(MODE_VAR, mode)
            .output()
            .expect("benchmark child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout
            .lines()
            .find_map(|line| line.split_once("BENCH|").map(|(_, rest)| rest))
            .unwrap_or_else(|| panic!("{mode}: no result\n{stdout}"));
        let fields: Vec<&str> = line.split('|').collect();
        println!(
            "| {} | {} | {} | {} |",
            fields[0], fields[1], fields[2], fields[3]
        );
    }
}
