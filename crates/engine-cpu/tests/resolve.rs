//! Mode resolution on recorded topologies; nothing here touches the host.

use engine_cpu::{
    AffinityMode, Architecture, CoreClass, CoreSet, LogicalCpu, Note, Pin, Platform, PoolPlan,
    ThreadPlan, Topology, resolve,
};
use std::num::NonZeroUsize;

const MIB: u64 = 1024 * 1024;

/// A run of identical physical cores on consecutive logical ids.
struct Cores {
    count: usize,
    smt: u8,
    class: CoreClass,
    l3: Option<usize>,
}

fn cores(count: usize, smt: u8, class: CoreClass, l3: Option<usize>) -> Cores {
    Cores {
        count,
        smt,
        class,
        l3,
    }
}

fn topology(platform: Platform, runs: &[Cores], l3_sizes: &[u64]) -> Topology {
    let (mut cpus, mut id, mut core) = (Vec::new(), 0, 0);
    for run in runs {
        for _ in 0..run.count {
            for smt_index in 0..run.smt {
                cpus.push(LogicalCpu {
                    id,
                    core,
                    class: run.class,
                    smt_index,
                    l3: run.l3,
                });
                id += 1;
            }
            core += 1;
        }
    }
    Topology::new(platform, cpus, l3_sizes.to_vec()).unwrap()
}

use CoreClass::{Efficiency as E, Performance as P};

/// Intel 8P+16E, SMT on the P cores only (i9-13900K shape).
fn hybrid_8p16e(platform: Platform) -> Topology {
    topology(
        platform,
        &[cores(8, 2, P, Some(0)), cores(16, 1, E, Some(0))],
        &[36 * MIB],
    )
}

fn plan(mode: AffinityMode, topology: &Topology) -> ThreadPlan {
    resolve(mode, topology, &topology.all(), 7)
}

fn count(n: usize) -> AffinityMode {
    AffinityMode::Count(NonZeroUsize::new(n).unwrap())
}

fn set(range: std::ops::Range<usize>) -> CoreSet {
    CoreSet::new(range)
}

fn threads(pool: &Option<PoolPlan>) -> usize {
    pool.as_ref().map_or(0, PoolPlan::threads)
}

fn pins(pool: &Option<PoolPlan>) -> &[Pin] {
    &pool.as_ref().unwrap().pins
}

fn all_set(pool: &Option<PoolPlan>, expected: &CoreSet) -> bool {
    pins(pool)
        .iter()
        .all(|pin| *pin == Pin::Set(expected.clone()))
}

fn all_free(pool: &Option<PoolPlan>) -> bool {
    pins(pool).iter().all(|pin| *pin == Pin::Free)
}

fn cores_of(pool: &Option<PoolPlan>) -> Vec<usize> {
    pins(pool)
        .iter()
        .map(|pin| match pin {
            Pin::Core(id) => *id,
            other => panic!("expected a core pin, got {other}"),
        })
        .collect()
}

#[test]
fn hybrid_auto_confines_compute_to_p_and_aux_to_e() {
    let topology = hybrid_8p16e(Platform::Windows);
    let plan = plan(AffinityMode::Auto, &topology);
    assert_eq!(plan.architecture, Architecture::Hybrid);
    assert_eq!(threads(&plan.compute), 7);
    assert!(all_set(&plan.compute, &set(0..16)));
    assert_eq!((threads(&plan.io), threads(&plan.async_compute)), (8, 8));
    assert!(all_set(&plan.io, &set(16..32)) && all_set(&plan.async_compute, &set(16..32)));
    assert_eq!(plan.main_thread, Pin::Set(set(0..16)));
}

#[test]
fn hybrid_auto_on_linux_leaves_the_main_thread_free() {
    let plan = plan(AffinityMode::Auto, &hybrid_8p16e(Platform::Linux));
    assert_eq!(plan.main_thread, Pin::Free);
    assert!(plan.notes.contains(&Note::MainThreadUnrestricted));
}

#[test]
fn hybrid_explicit_modes() {
    let topology = hybrid_8p16e(Platform::Windows);
    let performance = plan(AffinityMode::Performance, &topology);
    assert_eq!(threads(&performance.compute), 16);
    assert!(all_set(&performance.compute, &set(0..16)));
    assert_eq!(performance.main_thread, Pin::Free);
    let efficiency = plan(AffinityMode::Efficiency, &topology);
    assert_eq!(threads(&efficiency.compute), 16);
    assert!(all_set(&efficiency.compute, &set(16..32)));
    let physical = plan(AffinityMode::Physical, &topology);
    let expected: Vec<usize> = (0..16).step_by(2).chain(16..32).collect();
    assert_eq!(cores_of(&physical.compute), expected);
    let all = plan(AffinityMode::All, &topology);
    assert!(all.compute.is_none() && all.io.is_none() && all.async_compute.is_none());
}

#[test]
fn count_picks_distinct_allowed_cores_reproducibly() {
    let topology = hybrid_8p16e(Platform::Windows);
    let first = resolve(count(6), &topology, &topology.all(), 42);
    let chosen = cores_of(&first.compute);
    assert_eq!(chosen.len(), 6);
    assert_eq!(CoreSet::new(chosen.iter().copied()).len(), 6);
    assert_eq!(first.seed, Some(42));
    assert_eq!(resolve(count(6), &topology, &topology.all(), 42), first);
    assert!(all_set(&first.io, &CoreSet::new(chosen)));
    let other: Vec<_> = (0..8)
        .map(|seed| cores_of(&resolve(count(6), &topology, &topology.all(), seed).compute))
        .collect();
    assert!(
        other.iter().any(|choice| *choice != other[0]),
        "seed changes the choice"
    );
}

#[test]
fn homogeneous_smt() {
    let topology = topology(Platform::Linux, &[cores(8, 2, P, Some(0))], &[32 * MIB]);
    let auto = plan(AffinityMode::Auto, &topology);
    assert_eq!(auto.architecture, Architecture::Uniform);
    assert_eq!(threads(&auto.compute), 7);
    assert!(all_free(&auto.compute) && all_free(&auto.io));
    assert_eq!((threads(&auto.io), threads(&auto.async_compute)), (4, 4));
    let performance = plan(AffinityMode::Performance, &topology);
    assert!(performance.compute.is_none());
    assert!(performance.notes.contains(&Note::SingleCoreClass));
    let efficiency = plan(AffinityMode::Efficiency, &topology);
    assert!(efficiency.compute.is_none());
    assert!(efficiency.notes.contains(&Note::NoEfficiencyCores));
    let physical = plan(AffinityMode::Physical, &topology);
    assert_eq!(
        cores_of(&physical.compute),
        (0..16).step_by(2).collect::<Vec<_>>()
    );
}

#[test]
fn no_smt() {
    let topology = topology(Platform::Windows, &[cores(6, 1, P, Some(0))], &[16 * MIB]);
    assert_eq!(threads(&plan(AffinityMode::Auto, &topology).compute), 5);
    assert_eq!(
        cores_of(&plan(AffinityMode::Physical, &topology).compute),
        (0..6).collect::<Vec<_>>()
    );
}

#[test]
fn more_than_64_logical_cpus() {
    // Two 48-core SMT sockets: 192 logical CPUs in three Windows processor groups.
    let topology = topology(
        Platform::Windows,
        &[cores(48, 2, P, Some(0)), cores(48, 2, P, Some(1))],
        &[128 * MIB, 128 * MIB],
    );
    let auto = plan(AffinityMode::Auto, &topology);
    assert_eq!(auto.architecture, Architecture::SplitCache);
    assert_eq!(threads(&auto.compute), 47);
    assert!(all_set(&auto.compute, &set(0..96)));
    assert!(all_set(&auto.io, &set(96..192)));
    let clamped = plan(count(200), &topology);
    assert_eq!(threads(&clamped.compute), 192);
    assert!(clamped.notes.contains(&Note::CountClamped {
        requested: 200,
        granted: 192
    }));
    assert_eq!(
        threads(&plan(AffinityMode::Physical, &topology).compute),
        96
    );
    // A process confined to processor group 1 only sees its 64 CPUs.
    let group1 = resolve(count(100), &topology, &set(64..128), 3);
    assert!(
        cores_of(&group1.compute)
            .iter()
            .all(|id| (64..128).contains(id))
    );
    assert_eq!(threads(&group1.compute), 64);
}

#[test]
fn single_core() {
    let topology = topology(Platform::Linux, &[cores(1, 1, P, Some(0))], &[MIB]);
    for mode in [
        AffinityMode::Auto,
        AffinityMode::Physical,
        count(3),
        AffinityMode::Efficiency,
    ] {
        let plan = plan(mode, &topology);
        let compute = plan.compute_threads();
        assert!(compute.is_none() || compute == Some(1), "{mode}: {plan}");
        for pool in [&plan.io, &plan.async_compute] {
            assert!(
                pool.is_none() || threads(pool) == 1,
                "{mode}: every pool >= 1"
            );
        }
    }
    let clamped = plan(count(3), &topology);
    assert_eq!(cores_of(&clamped.compute), vec![0]);
}

#[test]
fn two_cores_without_smt() {
    let topology = topology(Platform::Windows, &[cores(2, 1, P, Some(0))], &[4 * MIB]);
    let auto = plan(AffinityMode::Auto, &topology);
    assert_eq!(
        (
            threads(&auto.compute),
            threads(&auto.io),
            threads(&auto.async_compute)
        ),
        (1, 1, 1)
    );
}

#[test]
fn lakefield_1p4e_is_treated_as_uniform() {
    let topology = topology(
        Platform::Windows,
        &[cores(1, 1, P, Some(0)), cores(4, 1, E, Some(0))],
        &[4 * MIB],
    );
    let auto = plan(AffinityMode::Auto, &topology);
    assert_eq!(auto.architecture, Architecture::Uniform);
    assert!(auto.notes.contains(&Note::SmallFastCluster { physical: 1 }));
    assert_eq!(threads(&auto.compute), 4);
    assert!(all_free(&auto.compute));
    assert_eq!(auto.main_thread, Pin::Free);
    assert_eq!(
        threads(&plan(AffinityMode::Performance, &topology).compute),
        1
    );
    assert_eq!(
        threads(&plan(AffinityMode::Efficiency, &topology).compute),
        4
    );
}

#[test]
fn amd_x3d_dual_ccd_uses_the_large_cache_domain() {
    let topology = topology(
        Platform::Windows,
        &[cores(8, 2, P, Some(0)), cores(8, 2, P, Some(1))],
        &[96 * MIB, 32 * MIB],
    );
    let auto = plan(AffinityMode::Auto, &topology);
    assert_eq!(
        auto.architecture,
        Architecture::AsymmetricCache { large: 0 }
    );
    assert_eq!(threads(&auto.compute), 7);
    assert!(all_set(&auto.compute, &set(0..16)));
    assert!(all_set(&auto.io, &set(16..32)) && all_set(&auto.async_compute, &set(16..32)));
    assert_eq!((threads(&auto.io), threads(&auto.async_compute)), (4, 4));
    assert_eq!(auto.main_thread, Pin::Set(set(0..16)));
}

#[test]
fn x3d_with_the_large_cache_on_the_second_ccd() {
    let topology = topology(
        Platform::Linux,
        &[cores(8, 2, P, Some(0)), cores(8, 2, P, Some(1))],
        &[32 * MIB, 96 * MIB],
    );
    let auto = plan(AffinityMode::Auto, &topology);
    assert_eq!(
        auto.architecture,
        Architecture::AsymmetricCache { large: 1 }
    );
    assert!(all_set(&auto.compute, &set(16..32)));
}

#[test]
fn ordinary_dual_ccd_confines_compute_to_one_domain() {
    let topology = topology(
        Platform::Windows,
        &[cores(8, 2, P, Some(0)), cores(8, 2, P, Some(1))],
        &[32 * MIB, 32 * MIB],
    );
    let auto = plan(AffinityMode::Auto, &topology);
    assert_eq!(auto.architecture, Architecture::SplitCache);
    assert_eq!(threads(&auto.compute), 7);
    assert!(all_set(&auto.compute, &set(0..16)));
    assert!(all_set(&auto.io, &set(16..32)));
}

#[test]
fn l3_sizes_within_ten_percent_are_equal() {
    let topology = topology(
        Platform::Windows,
        &[cores(8, 2, P, Some(0)), cores(8, 2, P, Some(1))],
        &[34 * MIB, 32 * MIB],
    );
    assert_eq!(
        plan(AffinityMode::Auto, &topology).architecture,
        Architecture::SplitCache
    );
}

#[test]
fn two_small_equal_domains_use_the_whole_machine() {
    let topology = topology(
        Platform::Linux,
        &[cores(4, 1, P, Some(0)), cores(4, 1, P, Some(1))],
        &[8 * MIB, 8 * MIB],
    );
    let auto = plan(AffinityMode::Auto, &topology);
    assert_eq!(auto.architecture, Architecture::Uniform);
    assert!(
        auto.notes
            .contains(&Note::SmallCacheDomains { physical: 4 })
    );
    assert_eq!(threads(&auto.compute), 7);
    assert!(all_free(&auto.compute) && all_free(&auto.io) && all_free(&auto.async_compute));
}

#[test]
fn vm_without_l3_data_is_uniform() {
    let topology = topology(Platform::Linux, &[cores(8, 1, P, None)], &[]);
    let auto = plan(AffinityMode::Auto, &topology);
    assert_eq!(auto.architecture, Architecture::Uniform);
    assert_eq!(threads(&auto.compute), 7);
}

#[test]
fn unknown_l3_sizes_fall_back_to_uniform() {
    let topology = topology(
        Platform::Linux,
        &[cores(8, 2, P, Some(0)), cores(8, 2, P, Some(1))],
        &[0, 0],
    );
    let auto = plan(AffinityMode::Auto, &topology);
    assert_eq!(auto.architecture, Architecture::Uniform);
    assert!(auto.notes.contains(&Note::L3SizesUnknown));
    assert_eq!(threads(&auto.compute), 15);
}

#[test]
fn apple_4p4e_sizes_pools_without_affinity() {
    let topology = topology(
        Platform::MacOs,
        &[cores(4, 1, P, None), cores(4, 1, E, None)],
        &[],
    );
    let auto = plan(AffinityMode::Auto, &topology);
    assert_eq!(auto.architecture, Architecture::Hybrid);
    assert_eq!(threads(&auto.compute), 3);
    assert_eq!((threads(&auto.io), threads(&auto.async_compute)), (2, 2));
    assert_eq!(auto.main_thread, Pin::Free);
    assert!(auto.notes.contains(&Note::NoAffinity(Platform::MacOs)));
}

#[test]
fn hybrid_with_one_e_core_shares_the_p_set() {
    let topology = topology(
        Platform::Windows,
        &[cores(4, 2, P, Some(0)), cores(1, 1, E, Some(0))],
        &[8 * MIB],
    );
    let auto = plan(AffinityMode::Auto, &topology);
    assert!(auto.notes.contains(&Note::FewEfficiencyCores));
    assert!(all_set(&auto.io, &set(0..8)));
    assert_eq!((threads(&auto.io), threads(&auto.async_compute)), (1, 1));
}

#[test]
fn allowed_set_restricts_and_an_empty_one_falls_back() {
    let topology = hybrid_8p16e(Platform::Linux);
    // A process confined to the E cores: performance has nothing to use.
    let performance = resolve(AffinityMode::Performance, &topology, &set(16..32), 1);
    assert!(performance.compute.is_none());
    assert!(performance.notes.contains(&Note::NoPerformanceCores));
    let auto = resolve(AffinityMode::Auto, &topology, &set(16..32), 1);
    assert_eq!(threads(&auto.compute), 15);
    let empty = resolve(AffinityMode::Auto, &topology, &set(100..104), 1);
    assert!(empty.notes.contains(&Note::AllowedSetEmpty));
    assert_eq!(threads(&empty.compute), 7);
}

#[test]
fn modes_deserialize_from_project_json() {
    let parse = |text: &str| serde_json::from_str::<AffinityMode>(text);
    assert_eq!(parse("\"auto\"").unwrap(), AffinityMode::Auto);
    assert_eq!(parse("{\"count\":4}").unwrap(), count(4));
    assert!(parse("{\"count\":0}").is_err());
    assert_eq!(serde_json::to_string(&count(4)).unwrap(), "{\"count\":4}");
    assert_eq!(AffinityMode::default(), AffinityMode::Auto);
}
