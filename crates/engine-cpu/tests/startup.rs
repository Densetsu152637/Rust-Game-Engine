//! The global set-up on this host. Its own test binary (the pools are
//! process-global) and ignored by default: it changes real thread affinity.

use bevy_tasks::{AsyncComputeTaskPool, ComputeTaskPool, IoTaskPool};
use engine_cpu::{AffinityMode, start_up};

#[test]
#[ignore = "builds the process-global task pools and restricts the calling thread"]
fn start_up_builds_the_planned_pools_once() {
    let report = start_up(AffinityMode::Auto);
    println!("{}", report.plan);
    let threads = |pool: &Option<engine_cpu::PoolPlan>| pool.as_ref().map(|p| p.threads());
    assert_eq!(
        threads(&report.plan.compute),
        Some(ComputeTaskPool::get().thread_num())
    );
    assert_eq!(
        threads(&report.plan.async_compute),
        Some(AsyncComputeTaskPool::get().thread_num())
    );
    assert_eq!(
        threads(&report.plan.io),
        Some(IoTaskPool::get().thread_num())
    );
    assert!(report.pools.mismatches.is_empty());
    let again = start_up(AffinityMode::Auto);
    assert!(again.pools.built.is_empty(), "idempotent");
}
