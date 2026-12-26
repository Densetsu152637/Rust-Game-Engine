//! CPU replay of queue payloads and mesh draw plans. No GPU timings.

use bytemuck::Zeroable;
use engine_render_pipeline::instance_upload::{mesh_groups, write_changes};
use engine_render_pipeline::{GpuInstance, Grouping};
use engine_replay::{Conditions, Sample, Variant, compare};
use glam::{Mat4, Vec3};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

const SEED: u64 = 7123;

fn digest(data: impl Hash) -> u64 {
    let mut hash = DefaultHasher::new();
    data.hash(&mut hash);
    hash.finish()
}

fn conditions(workload: &str) -> Conditions {
    let mut run = Conditions::new(workload, SEED, [1920, 1080], "fixed synthetic masks");
    run.device = std::env::var("REPLAY_CPU").ok();
    run
}

#[derive(Clone, Copy, Debug)]
enum Motion {
    Static,
    Sparse,
    Dense,
    Reorder,
}

fn agent(index: usize, frame: usize, motion: Motion) -> GpuInstance {
    let moving = match motion {
        Motion::Sparse => index < 32,
        Motion::Dense => true,
        _ => false,
    };
    let transform = |tick: usize| {
        let shift = if moving { tick as f32 * 0.01 } else { 0.0 };
        let x = (index % 256) as f32 + shift;
        let z = (index / 256) as f32;
        Mat4::from_translation(Vec3::new(x, 0.0, -z))
    };
    let world = transform(frame);
    GpuInstance {
        world_from_local: world.to_cols_array_2d(),
        normal_from_local: world.inverse().transpose().to_cols_array_2d(),
        previous_world_from_local: transform(frame.saturating_sub(1)).to_cols_array_2d(),
        params: [index as u32, 0, 0, 0],
    }
}

fn upload(count: usize, motion: Motion, frames: usize) -> Result<String, String> {
    let name = format!("{count} instances, {motion:?}, full vs dirty uploads");
    let report = compare(conditions(&name), frames, |variant| {
        let mut previous = Vec::new();
        let mut current = Vec::new();
        let mut destination = vec![GpuInstance::zeroed(); count];
        move |frame| {
            let start = Instant::now();
            current.clear();
            let allocation = current.capacity() < count;
            current.reserve(count);
            current.extend((0..count).map(|i| agent(i, frame, motion)));
            if matches!(motion, Motion::Reorder) && !frame.is_multiple_of(2) {
                current.reverse();
            }
            let extraction = start.elapsed();
            let encoding = Instant::now();
            let mut uploaded = 0;
            let mut writes = 0;
            let target: &mut [u8] = bytemuck::cast_slice_mut(&mut destination);
            write_changes(&previous, &current, |offset, bytes| {
                let start = offset as usize;
                target[start..start + bytes.len()].copy_from_slice(bytes);
                uploaded += bytes.len() as u64;
                writes += 1;
            });
            let elapsed = encoding.elapsed();
            assert_eq!(destination, current);
            match variant {
                Variant::Baseline => current = Vec::new(),
                Variant::Candidate => std::mem::swap(&mut previous, &mut current),
            }
            Sample {
                state: digest(bytemuck::cast_slice::<_, u8>(&destination)),
                work: Some(writes),
                allocations: Some(u64::from(allocation)),
                upload_bytes: Some(uploaded),
                extraction_ns: u64::try_from(extraction.as_nanos()).ok(),
                encoding_ns: u64::try_from(elapsed.as_nanos()).ok(),
                ..Sample::default()
            }
        }
    })?;
    report.json().map_err(|error| error.to_string())
}

type Key = (u64, u64);

fn draws(keys: &[Key], grouping: Grouping, variant: Variant) -> Vec<(Vec<usize>, Key)> {
    mesh_groups(keys, grouping, variant == Variant::Candidate)
}

fn draw_sample(keys: &[Key], frame: usize, variant: Variant) -> Sample {
    // Last tenth is already sorted back to front. Opaque masks move each tick.
    let split = keys.len() * 9 / 10;
    let start = Instant::now();
    let opaque = draws(&keys[..split], Grouping::ByKey, variant);
    let transparent = draws(&keys[split..], Grouping::Consecutive, variant);
    let elapsed = start.elapsed();
    let count = opaque.len() + transparent.len();
    if variant == Variant::Candidate {
        assert!(count < keys.len());
    }
    let mut visible = vec![false; split];
    for (members, key) in opaque {
        for index in members {
            assert_eq!(key, keys[index]);
            if !(index + frame + SEED as usize).is_multiple_of(5) {
                assert!(!visible[index]);
                visible[index] = true;
            }
        }
    }
    let mut order = Vec::new();
    for (members, key) in transparent {
        for index in members {
            assert_eq!(key, keys[split + index]);
            order.push(split + index);
        }
    }
    assert!(order.iter().copied().eq(split..keys.len()));
    Sample {
        state: digest((visible, order)),
        work: Some(count as u64),
        encoding_ns: u64::try_from(elapsed.as_nanos()).ok(),
        ..Sample::default()
    }
}

fn batching(count: usize, materials: usize, frames: usize) -> Result<String, String> {
    let name = format!("{count} agents, {materials} materials, single vs grouped draws");
    let report = compare(conditions(&name), frames, |variant| {
        let keys: Vec<_> = (0..count)
            .map(|i| (SEED, ((i / 4) % materials) as u64))
            .collect();
        move |frame| draw_sample(&keys, frame, variant)
    })?;
    report.json().map_err(|error| error.to_string())
}

fn main() -> Result<(), String> {
    let full = std::env::args().any(|arg| arg == "--full");
    let sizes: &[usize] = if full { &[10_000, 60_000] } else { &[256] };
    let frames = if full { 30 } else { 4 };
    let mut reports = Vec::new();
    for &size in sizes {
        for mode in [
            Motion::Static,
            Motion::Sparse,
            Motion::Dense,
            Motion::Reorder,
        ] {
            reports.push(upload(size, mode, frames)?);
        }
        for materials in [1, 16] {
            reports.push(batching(size, materials, frames)?);
        }
    }
    println!("[{}]", reports.join(","));
    Ok(())
}

#[test]
fn full_size_grouping_keeps_visibility_and_transparent_order() {
    for size in [10_000, 60_000] {
        for materials in [1, 16] {
            batching(size, materials, 2).unwrap();
        }
    }
}
