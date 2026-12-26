//! CPU replay of full and rigid extraction. Allocation sampling uses the sibling Divan bench.

mod fixture;

use engine_project::rendering3d::SceneRenderFrame;
use engine_replay::{Conditions, Sample, compare};
use fixture::{SEED, Swarm};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

fn digest(swarm: &Swarm, frame: &SceneRenderFrame) -> u64 {
    let mut hash = DefaultHasher::new();
    for draw in &frame.meshes {
        draw.id.hash(&mut hash);
        draw.model.map(|col| col.map(f32::to_bits)).hash(&mut hash);
        draw.material.tint.map(f32::to_bits).hash(&mut hash);
        draw.material.transparent.hash(&mut hash);
    }
    for &entity in &swarm.agents {
        swarm
            .runtime
            .retained_world_bounds(entity)
            .map(|bounds| bounds.map(|point| point.map(f32::to_bits)))
            .hash(&mut hash);
    }
    hash.finish()
}

fn replay(count: usize, stride: usize, frames: usize) -> Result<Value, String> {
    let name = format!("{count} agents, {}% moving, full vs rigid", 100 / stride);
    let mut conditions = Conditions::new(&name, SEED, [0; 2], "fixed at z=6");
    conditions.device = std::env::var("REPLAY_CPU").ok();
    let report = compare(conditions, frames, |variant| {
        let mut swarm = Swarm::new(count, variant);
        move |_| {
            swarm.advance(stride);
            let start = Instant::now();
            let frame = swarm.extract();
            let elapsed = start.elapsed();
            Sample {
                extraction_ns: u64::try_from(elapsed.as_nanos()).ok(),
                work: Some(swarm.runtime.extraction_stats().copied as u64),
                state: digest(&swarm, &frame),
                ..Sample::default()
            }
        }
    })?;
    let p95: Vec<_> = report
        .runs
        .iter()
        .map(|run| {
            let samples = run.frames.iter().map(|f| f.sample.extraction_ns);
            let mut times: Vec<_> = samples.collect();
            times.sort_unstable();
            times[(95 * times.len()).div_ceil(100) - 1]
        })
        .collect();
    Ok(json!({"extraction_p95_ns":p95, "replay":report}))
}

fn main() -> Result<(), String> {
    let full = std::env::args().any(|arg| arg == "--full");
    let sizes: &[usize] = if full { &[10_000, 60_000] } else { &[200] };
    let mut reports = Vec::new();
    for &count in sizes {
        for stride in [100, 1] {
            reports.push(replay(count, stride, if full { 100 } else { 4 })?);
        }
    }
    println!("{}", json!(reports));
    Ok(())
}

#[test]
fn smoke_matches_draw_order_and_bounds_at_both_densities() {
    for stride in [100, 1] {
        replay(100, stride, 2).expect("reference parity");
    }
}
