//! Workload shared by the frame benchmarks (`frame_bench.rs`, `phased_bench.rs`):
//! the calibrated work unit, the four `par_iter_mut` compute systems, the `game`
//! scene's serial system, background task chains and audio-like cadence thread,
//! and the statistics helpers.

use bevy_ecs::prelude::*;
use bevy_tasks::{AsyncComputeTaskPool, IoTaskPool, TaskPool, TaskPoolBuilder};
use std::{
    hint::black_box,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

pub(crate) const GAME_ENTITIES: usize = 50_000;
pub(crate) const WARM_UP: usize = 200;

/// Serial main-thread work per `game` frame.
pub(crate) const SERIAL_MICROS: u64 = 1_000;
/// Background task length range (inclusive).
pub(crate) const BACKGROUND_MICROS: (u64, u64) = (500, 2_000);
/// Cadence thread period (an audio buffer of 256 frames at 48 kHz) and its work.
pub(crate) const CADENCE_MICROS: u64 = 5_333;
pub(crate) const CADENCE_WORK_MICROS: u64 = 300;
pub(crate) const DEFAULT_REPS: usize = 3;

pub(crate) const FRAMES_VAR: &str = "ENGINE_CPU_BENCH_FRAMES";
pub(crate) const REPS_VAR: &str = "ENGINE_CPU_BENCH_REPS";
pub(crate) const UNITS_VAR: &str = "ENGINE_CPU_BENCH_UNITS_PER_MS";

#[derive(Component)]
pub(crate) struct A(pub(crate) f32);
#[derive(Component)]
pub(crate) struct B(pub(crate) f32);
#[derive(Component)]
pub(crate) struct C(pub(crate) f32);
#[derive(Component)]
pub(crate) struct D(pub(crate) f32);

pub(crate) fn churn(value: f32) -> f32 {
    let mut x = value;
    for round in 0..16 {
        x = (x + round as f32).sin() * 0.5 + x.cos() * 0.5;
    }
    x
}

pub(crate) fn system_a(mut query: Query<&mut A>) {
    query.par_iter_mut().for_each(|mut c| c.0 = churn(c.0));
}
pub(crate) fn system_b(mut query: Query<&mut B>) {
    query.par_iter_mut().for_each(|mut c| c.0 = churn(c.0));
}
pub(crate) fn system_c(mut query: Query<&mut C>) {
    query.par_iter_mut().for_each(|mut c| c.0 = churn(c.0));
}
pub(crate) fn system_d(mut query: Query<&mut D>) {
    query.par_iter_mut().for_each(|mut c| c.0 = churn(c.0));
}

/// `units` calls of [`churn`] in a dependency chain: the calibrated work unit.
pub(crate) fn work(units: u64) -> f32 {
    let mut x = 0.5_f32;
    for _ in 0..black_box(units) {
        x = churn(x);
    }
    black_box(x)
}

/// Work units per millisecond on the calling thread (fastest of five probes).
pub(crate) fn calibrate() -> u64 {
    const PROBE: u64 = 20_000;
    work(PROBE);
    let best = (0..5)
        .map(|_| {
            let started = Instant::now();
            work(PROBE);
            started.elapsed().as_secs_f64() * 1000.0
        })
        .fold(f64::MAX, f64::min);
    ((PROBE as f64 / best).round() as u64).max(1)
}

pub(crate) fn units_for(units_per_ms: u64, micros: u64) -> u64 {
    (units_per_ms * micros / 1000).max(1)
}

/// Serial work units for the `game` scene's exclusive system.
#[derive(Resource)]
pub(crate) struct SerialWork(pub(crate) u64);

/// Exclusive system: runs alone, on the thread running the schedule.
pub(crate) fn serial_main(world: &mut World) {
    let units = world.resource::<SerialWork>().0;
    work(units);
}

/// State shared by the `game` scene's background tasks and cadence thread.
pub(crate) struct GameLoad {
    pub(crate) units_per_ms: u64,
    pub(crate) stop: AtomicBool,
    pub(crate) measuring: AtomicBool,
    pub(crate) background_done: AtomicU64,
    pub(crate) ticks: AtomicU64,
    pub(crate) missed: AtomicU64,
    pub(crate) worst_late_micros: AtomicU64,
}

#[derive(Clone, Copy)]
pub(crate) enum Background {
    Async,
    Io,
}

impl Background {
    fn pool(self) -> &'static TaskPool {
        match self {
            Self::Async => AsyncComputeTaskPool::get(),
            Self::Io => IoTaskPool::get(),
        }
    }
}

pub(crate) fn xorshift(mut state: u64) -> u64 {
    state ^= state << 13;
    state ^= state >> 7;
    state ^ (state << 17)
}

/// Submit one background task; when it finishes it submits its successor until the
/// scene stops, so each chain keeps one pool thread busy.
pub(crate) fn submit(kind: Background, load: Arc<GameLoad>, seed: u64) {
    kind.pool()
        .spawn(async move {
            let next = xorshift(seed);
            let (low, high) = BACKGROUND_MICROS;
            let micros = low + next % (high - low + 1);
            work(units_for(load.units_per_ms, micros));
            if load.measuring.load(Ordering::Relaxed) {
                load.background_done.fetch_add(1, Ordering::Relaxed);
            }
            if !load.stop.load(Ordering::Relaxed) {
                submit(kind, load, next);
            }
        })
        .detach();
}

/// Bevy's default auxiliary pool size: a quarter of the logical CPUs, 1 to 4 threads.
/// Used when the mode left the pool to bevy (`all`).
pub(crate) fn bevy_default_pool() -> TaskPool {
    let logical = std::thread::available_parallelism().map_or(1, usize::from);
    TaskPoolBuilder::new()
        .num_threads((logical / 4).clamp(1, 4))
        .build()
}

/// The audio-like thread: a fixed workload every period; a tick that finishes after
/// its deadline (the next release) is a miss. Releases stay on the fixed grid, so a
/// late thread runs its overdue ticks back to back, as an audio queue would drain.
pub(crate) fn cadence(load: &GameLoad) {
    let period = Duration::from_micros(CADENCE_MICROS);
    let units = units_for(load.units_per_ms, CADENCE_WORK_MICROS);
    let mut release = Instant::now();
    while !load.stop.load(Ordering::Relaxed) {
        let deadline = release + period;
        work(units);
        let finished = Instant::now();
        if load.measuring.load(Ordering::Relaxed) {
            load.ticks.fetch_add(1, Ordering::Relaxed);
            if finished > deadline {
                load.missed.fetch_add(1, Ordering::Relaxed);
                let late = u64::try_from((finished - deadline).as_micros()).unwrap_or(u64::MAX);
                load.worst_late_micros.fetch_max(late, Ordering::Relaxed);
            }
        }
        release = deadline;
        if let Some(wait) = release.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
}

/// Start the `game` scene's background chains (one per async-compute and IO pool
/// thread) and its cadence thread.
pub(crate) fn start_game_load(units_per_ms: u64) -> (Arc<GameLoad>, JoinHandle<()>) {
    AsyncComputeTaskPool::get_or_init(bevy_default_pool);
    IoTaskPool::get_or_init(bevy_default_pool);
    let load = Arc::new(GameLoad {
        units_per_ms,
        stop: AtomicBool::new(false),
        measuring: AtomicBool::new(false),
        background_done: AtomicU64::new(0),
        ticks: AtomicU64::new(0),
        missed: AtomicU64::new(0),
        worst_late_micros: AtomicU64::new(0),
    });
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    for kind in [Background::Async, Background::Io] {
        for _ in 0..kind.pool().thread_num().max(1) {
            seed = xorshift(seed);
            submit(kind, Arc::clone(&load), seed);
        }
    }
    let cadence_load = Arc::clone(&load);
    let thread = std::thread::Builder::new()
        .name("bench cadence".to_owned())
        .spawn(move || cadence(&cadence_load))
        .expect("cadence thread");
    (load, thread)
}

/// Mean of the slowest `share` of frames (frames sorted slowest first).
pub(crate) fn slowest_mean(sorted: &[f64], share: usize) -> f64 {
    let count = (sorted.len() / share).max(1);
    sorted[..count].iter().sum::<f64>() / count as f64
}

pub(crate) fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}

/// "median (min..max)" of `values`, two decimals; "-" when there are none.
pub(crate) fn spread(mut values: Vec<f64>) -> String {
    if values.is_empty() {
        return "-".to_owned();
    }
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    let median = if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    };
    format!(
        "{median:.2} ({:.2}..{:.2})",
        values[0],
        values[values.len() - 1]
    )
}
