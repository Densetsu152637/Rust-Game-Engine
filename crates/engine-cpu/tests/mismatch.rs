//! The already-initialised pool warning. Its own test binary: bevy's task pools
//! are process-global, so this test owns its process's pools.

use bevy_tasks::{ComputeTaskPool, TaskPoolBuilder};
use engine_cpu::{
    AffinityMode, CoreClass, LogicalCpu, Platform, Topology, init_task_pools, resolve,
};

#[test]
fn a_pool_built_earlier_is_kept_and_reported() {
    // Something (here: the test) initialised the compute pool before set-up.
    ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(2).build());
    let cpus = (0..4)
        .map(|id| LogicalCpu {
            id,
            core: id,
            class: CoreClass::Performance,
            smt_index: 0,
            l3: Some(0),
        })
        .collect();
    let topology = Topology::new(Platform::Other, cpus, vec![1 << 20]).unwrap();
    let plan = resolve("count(3)".parse().unwrap(), &topology, &topology.all(), 0);
    assert_eq!(plan.compute_threads(), Some(3));

    let report = init_task_pools(&plan);
    assert_eq!(
        ComputeTaskPool::get().thread_num(),
        2,
        "the first pool wins"
    );
    assert_eq!(report.built, vec!["async compute", "io"]);
    assert_eq!(report.mismatches.len(), 1);
    assert!(report.mismatches[0].contains("compute task pool already initialised with 2 threads"));

    // A second set-up with another mode is a no-op that says a restart is needed.
    let other = resolve(AffinityMode::Physical, &topology, &topology.all(), 0);
    let again = init_task_pools(&other);
    assert!(again.built.is_empty());
    assert!(
        again
            .mismatches
            .iter()
            .any(|m| m.contains("already applied"))
    );
}
