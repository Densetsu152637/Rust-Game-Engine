//! CPU replay of fixed-point agents pursuing a moving target.

use bevy_tasks::{ComputeTaskPool, TaskPoolBuilder};
use engine_core::swarm::{Access, Execution, SwarmSchedule};
use engine_replay::{Conditions, Report, Sample, Variant, compare};
use serde::Serialize;
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};

const SEED: u64 = 42;

#[derive(Hash)]
struct Agent {
    position: [i32; 2],
    velocity: [i32; 2],
    moving: bool,
}

fn generate(count: usize, moving_percent: usize) -> Vec<Agent> {
    let mut seed = SEED;
    let mut coordinate = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((seed >> 48) as i32) - 32768
    };
    (0..count)
        .map(|i| Agent {
            position: [coordinate(), coordinate()],
            velocity: [0; 2],
            moving: i * 37 % 100 < moving_percent,
        })
        .collect()
}

fn pursue(agent: &mut Agent, target: [i32; 2]) {
    if !agent.moving {
        return;
    }
    for (axis, goal) in target.into_iter().enumerate() {
        let acceleration = (goal - agent.position[axis]).clamp(-4, 4);
        let speed = (agent.velocity[axis] + acceleration).clamp(-96, 96);
        agent.velocity[axis] = speed;
        agent.position[axis] += speed;
    }
}

#[derive(Serialize)]
struct Measurement<'a> {
    report: Report,
    timings: &'a [Timing],
}

#[derive(Serialize)]
struct Timing {
    scheduling_ns: u128,
    dispatch_ns: u128,
    join_ns: u128,
    tasks: usize,
    result_buffer_bytes: usize,
}

fn replay(count: usize, moving: usize, frames: usize) -> Result<String, String> {
    let pool = ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(2).build());
    let workers = pool.thread_num();
    let name = format!("{count} agents, {moving}% moving, {workers} workers");
    let mut conditions = Conditions::new(&name, SEED, [0; 2], "none");
    conditions.device = std::env::var("REPLAY_CPU").ok();
    let timings = RefCell::new(Vec::with_capacity(12 * frames));
    let report = compare(conditions, frames, |variant| {
        let mut agents = generate(count, moving);
        let schedule = match variant {
            Variant::Baseline => SwarmSchedule::Serial,
            Variant::Candidate => SwarmSchedule::Batched,
        };
        let timings = &timings;
        move |frame| {
            let target = [frame as i32 * 32, 4096 - frame as i32 * 16];
            let advance = |_, agent: &mut Agent| pursue(agent, target);
            let step = schedule.step(&mut agents, Access::Independent, advance);
            let tasks = match step.execution {
                Execution::Batched(n) => n,
                _ => 0,
            };
            timings.borrow_mut().push(Timing {
                scheduling_ns: step.scheduling.as_nanos(),
                dispatch_ns: step.dispatch.as_nanos(),
                join_ns: step.join.as_nanos(),
                tasks,
                result_buffer_bytes: step.result_buffer_bytes,
            });
            let mut digest = DefaultHasher::new();
            agents.hash(&mut digest);
            Sample {
                state: digest.finish(),
                simulation_ns: u64::try_from(step.simulation.as_nanos()).ok(),
                work: Some(count as u64),
                upload_bytes: Some(0),
                ..Sample::default()
            }
        }
    })?;
    encode(report, &timings.into_inner()[2 * frames..], frames)
}

fn encode(report: Report, timings: &[Timing], frames: usize) -> Result<String, String> {
    for (run, times) in report.runs.iter().zip(timings.chunks(frames)) {
        if run.variant == Variant::Candidate && times.iter().any(|time| time.tasks < 2) {
            return Err("candidate requires two workers and two batches".into());
        }
    }
    let measurement = Measurement { report, timings };
    serde_json::to_string(&measurement).map_err(|error| error.to_string())
}

fn main() -> Result<(), String> {
    let full = std::env::args().any(|arg| arg == "--full");
    let counts: &[usize] = if full { &[10_000, 60_000] } else { &[4096] };
    for &count in counts {
        for moving in [20, 100] {
            println!("{}", replay(count, moving, if full { 120 } else { 8 })?);
        }
    }
    Ok(())
}

#[test]
fn seeded_states_agree_at_both_release_sizes() {
    for count in [10_000, 60_000] {
        replay(count, 20, 4).unwrap();
    }
}
