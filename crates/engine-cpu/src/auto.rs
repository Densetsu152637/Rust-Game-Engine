//! The `auto` mode: classify the allowed CPUs and size the pools for that shape.
//! The rules are documented in `docs/threading.md`.

use crate::{
    mode::AffinityMode,
    plan::{AdaptivePlan, Architecture, Note, Pin, PoolPlan, Qos, ThreadPlan, default_aux_threads},
    topology::{CoreClass, CoreSet, Platform, Topology},
};

/// Fewest physical cores a fast cluster (P cores, large L3 domain) needs before
/// `auto` confines compute to it.
const MIN_FAST_PHYSICAL: usize = 4;
/// Fewest physical cores an equal L3 domain needs before compute stays inside it.
const MIN_DOMAIN_PHYSICAL: usize = 6;
/// L3 sizes within this ratio of each other are equal.
const EQUAL_L3_RATIO: f64 = 1.10;

/// The shape of the allowed CPUs, pushing the notes that explain any downgrade.
pub(crate) fn classify(
    topology: &Topology,
    allowed: &CoreSet,
    notes: &mut Vec<Note>,
) -> Architecture {
    let performance = topology.class_set(allowed, CoreClass::Performance);
    let efficiency = topology.class_set(allowed, CoreClass::Efficiency);
    if !performance.is_empty() && !efficiency.is_empty() {
        let physical = topology.physical_cores(&performance);
        if physical >= MIN_FAST_PHYSICAL {
            return Architecture::Hybrid;
        }
        notes.push(Note::SmallFastCluster { physical });
        return Architecture::Uniform;
    }
    let domains = domains(topology, allowed);
    if domains.len() < 2 {
        return Architecture::Uniform;
    }
    let sizes: Vec<u64> = domains
        .iter()
        .map(|&(index, _)| topology.l3_sizes()[index])
        .collect();
    if sizes.contains(&0) {
        notes.push(Note::L3SizesUnknown);
        return Architecture::Uniform;
    }
    let (min, max) = (sizes.iter().min(), sizes.iter().max());
    let (Some(&min), Some(&max)) = (min, max) else {
        return Architecture::Uniform;
    };
    if max as f64 <= min as f64 * EQUAL_L3_RATIO {
        let (_, physical) = largest_domain(topology, allowed);
        if physical >= MIN_DOMAIN_PHYSICAL {
            return Architecture::SplitCache;
        }
        notes.push(Note::SmallCacheDomains { physical });
        return Architecture::Uniform;
    }
    let large = domains
        .iter()
        .map(|&(index, _)| index)
        .max_by_key(|&index| (topology.l3_sizes()[index], std::cmp::Reverse(index)))
        .unwrap_or(0);
    let physical = topology.physical_cores(&domain_set(topology, allowed, large));
    if physical >= MIN_FAST_PHYSICAL {
        Architecture::AsymmetricCache { large }
    } else {
        notes.push(Note::SmallFastCluster { physical });
        Architecture::Uniform
    }
}

/// `auto` plan for the allowed CPUs.
pub(crate) fn resolve(topology: &Topology, allowed: &CoreSet) -> ThreadPlan {
    let platform = topology.platform();
    let mut notes = Vec::new();
    let architecture = classify(topology, allowed, &mut notes);
    let mut plan = ThreadPlan::new(AffinityMode::Auto, architecture, platform);
    match split(topology, allowed, architecture) {
        Some((fast, slow, sizes)) => {
            confine(&mut plan, (&fast, &slow), sizes);
            match platform {
                Platform::Windows => plan.main_thread = Pin::Set(fast),
                Platform::Linux => notes.push(Note::MainThreadUnrestricted),
                Platform::MacOs | Platform::Other => {}
            }
        }
        None if architecture == Architecture::Hybrid => {
            adaptive(&mut plan, topology, allowed, &mut notes);
        }
        // Uniform CPUs: every pool at bevy's default and nothing pinned, exactly like
        // `all` (user decision 2026-12-20, from the frame benchmark).
        None => {}
    }
    plan.notes = notes;
    plan
}

/// Hybrid `auto`: bevy-default pool sizes, unpinned (the throughput profile), plus
/// the P and E sets the adaptive controller needs for the paced profile. Without
/// 2 efficiency cores or without thread affinity the plan stays exactly `all`.
fn adaptive(plan: &mut ThreadPlan, topology: &Topology, allowed: &CoreSet, notes: &mut Vec<Note>) {
    let platform = topology.platform();
    let performance = topology.class_set(allowed, CoreClass::Performance);
    let efficiency = topology.class_set(allowed, CoreClass::Efficiency);
    if efficiency.len() < 2 {
        notes.push(Note::FewEfficiencyCores);
        return;
    }
    if !platform.has_affinity() {
        return;
    }
    let aux = default_aux_threads(allowed.len());
    plan.compute = Some(PoolPlan::free(allowed.len()));
    plan.async_compute = Some(PoolPlan::free(aux));
    plan.io = Some(PoolPlan::free(aux));
    let paced_main_thread = match platform {
        Platform::Windows => Pin::Set(performance.clone()),
        _ => {
            notes.push(Note::MainThreadUnrestricted);
            Pin::Free
        }
    };
    plan.adaptive = Some(AdaptivePlan {
        paced_compute: performance.len().saturating_sub(1).max(1),
        floor_compute: topology
            .physical_cores(&performance)
            .saturating_sub(1)
            .max(1),
        performance,
        efficiency,
        allowed: allowed.clone(),
        paced_main_thread,
    });
}

/// The fast set for compute, the slow set for IO and async compute, and the
/// (IO, async compute) thread counts; `None` when no static confinement applies
/// (uniform, and hybrid, which adapts at run time instead).
fn split(
    topology: &Topology,
    allowed: &CoreSet,
    architecture: Architecture,
) -> Option<(CoreSet, CoreSet, (usize, usize))> {
    let aux = default_aux_threads(allowed.len());
    let rest = |set: &CoreSet| {
        CoreSet::new(
            allowed
                .ids()
                .iter()
                .copied()
                .filter(|id| !set.contains(*id)),
        )
    };
    let fast = match architecture {
        Architecture::Hybrid | Architecture::Uniform => return None,
        Architecture::AsymmetricCache { large } => domain_set(topology, allowed, large),
        Architecture::SplitCache => {
            let (index, _) = largest_domain(topology, allowed);
            domain_set(topology, allowed, index)
        }
    };
    let slow = rest(&fast);
    Some((fast, slow, (aux, aux)))
}

/// The L3 domain with the most allowed physical cores (lowest index on a tie).
fn largest_domain(topology: &Topology, allowed: &CoreSet) -> (usize, usize) {
    domains(topology, allowed)
        .into_iter()
        .map(|(index, set)| (index, topology.physical_cores(&set)))
        .max_by_key(|&(index, physical)| (physical, std::cmp::Reverse(index)))
        .unwrap_or((0, 0))
}

/// Compute confined to `fast` (logical CPUs - 1 threads, SMT siblings included: the
/// 2026-12-20 benchmark showed the ECS gains from them), IO and async compute to `slow`.
fn confine(
    plan: &mut ThreadPlan,
    (fast, slow): (&CoreSet, &CoreSet),
    (io, async_compute): (usize, usize),
) {
    let compute = fast.len().saturating_sub(1).max(1);
    plan.compute = Some(PoolPlan::set(compute, fast, Some(Qos::Interactive)));
    plan.async_compute = Some(PoolPlan::set(async_compute, slow, Some(Qos::Utility)));
    plan.io = Some(PoolPlan::set(io, slow, Some(Qos::Utility)));
}

/// The allowed CPUs of each L3 domain that has any, by domain index.
fn domains(topology: &Topology, allowed: &CoreSet) -> Vec<(usize, CoreSet)> {
    let mut indices: Vec<usize> = topology.within(allowed).filter_map(|cpu| cpu.l3).collect();
    indices.sort_unstable();
    indices.dedup();
    indices
        .into_iter()
        .map(|index| (index, domain_set(topology, allowed, index)))
        .collect()
}

fn domain_set(topology: &Topology, allowed: &CoreSet, index: usize) -> CoreSet {
    CoreSet::new(
        topology
            .within(allowed)
            .filter(|cpu| cpu.l3 == Some(index))
            .map(|cpu| cpu.id),
    )
}
