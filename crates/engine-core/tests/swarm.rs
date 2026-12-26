//! This integration binary owns its two-worker compute pool.

mod common;

use bevy_tasks::{ComputeTaskPool, TaskPoolBuilder};
use common::{DT, Rng, app, update};
use engine_core::prelude::*;
use engine_core::swarm::{Access, Execution, SwarmSchedule};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Resource)]
struct Agents(Vec<u64>);

fn advance(mut agents: ResMut<Agents>) {
    let step = SwarmSchedule::Batched.step(&mut agents.0, Access::Independent, |i, x| {
        *x = x.wrapping_mul(3).wrapping_add(i as u64);
    });
    assert_eq!(step.execution, Execution::Batched(2));
}

fn reduce(mut agents: ResMut<Agents>) {
    let cursor = AtomicUsize::new(0);
    let step = SwarmSchedule::Batched.step(&mut agents.0, Access::Conflicting, |i, x| {
        assert_eq!(cursor.fetch_add(1, Ordering::Relaxed), i);
        *x = x.rotate_left(7);
    });
    assert_eq!(step.execution, Execution::Conflict);
    assert_eq!(cursor.into_inner(), agents.0.len());
}

#[test]
fn dependent_system_observes_all_chunks_every_tick() {
    ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(2).build());
    for count in [10_000, 60_000, 4097] {
        let mut rng = Rng::new(42);
        let mut expected: Vec<_> = (0..count).map(|_| rng.next_u64()).collect();
        let mut engine = app();
        engine.world_mut().insert_resource(Agents(expected.clone()));
        update(&mut engine).add_systems((advance, reduce).chain());
        for _ in 0..8 {
            engine.tick(DT).unwrap();
            for (i, x) in expected.iter_mut().enumerate() {
                *x = x.wrapping_mul(3).wrapping_add(i as u64).rotate_left(7);
            }
            assert_eq!(engine.world().resource::<Agents>().0, expected);
        }
    }
}

#[test]
fn serial_default_and_small_inputs_do_not_submit_tasks() {
    let mut values = [0; 4096];
    let inc = |_: usize, x: &mut i32| *x += 1;
    let step = SwarmSchedule::default().step(&mut values, Access::Independent, inc);
    assert_eq!(step.execution, Execution::Serial);
    for len in [0, 1, 2047] {
        let step = SwarmSchedule::Batched.step(&mut values[..len], Access::Independent, inc);
        assert_eq!(step.execution, Execution::Small);
    }
    assert_eq!(values[..2], [3, 2]);
    assert_eq!(values[2047], 1);
}
