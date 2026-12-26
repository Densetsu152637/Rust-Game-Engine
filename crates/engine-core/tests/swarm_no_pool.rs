//! Run in a dedicated process so engine startup cannot initialize the pool.

use engine_core::swarm::{Access, Execution, SwarmSchedule};

#[test]
fn missing_workers_fall_back_without_claiming_the_global_pool() {
    let mut values = vec![0; 10_000];
    let step = SwarmSchedule::Batched.step(&mut values, Access::Independent, |i, x| *x = i);
    assert_eq!(step.execution, Execution::Unavailable);
    assert!(values.into_iter().eq(0..10_000));
    assert!(bevy_tasks::ComputeTaskPool::try_get().is_none());
}
