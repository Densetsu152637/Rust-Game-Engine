//! Explicit modes: `all`, `count(n)`, `performance`, `efficiency`, `physical`.

use crate::{
    mode::AffinityMode,
    plan::{Note, Pin, PoolPlan, Qos, ThreadPlan, default_aux_threads},
    topology::{CoreClass, CoreSet, Topology},
};

/// Fill `plan`'s pools for its explicit (non-`auto`) mode, pushing fallback notes.
pub(crate) fn resolve(plan: &mut ThreadPlan, topology: &Topology, allowed: &CoreSet, seed: u64) {
    let aux = default_aux_threads(allowed.len());
    let performance = topology.class_set(allowed, CoreClass::Performance);
    let efficiency = topology.class_set(allowed, CoreClass::Efficiency);
    match plan.requested {
        AffinityMode::Performance if performance.is_empty() => {
            plan.notes.push(Note::NoPerformanceCores);
        }
        AffinityMode::Performance if efficiency.is_empty() => {
            plan.notes.push(Note::SingleCoreClass);
        }
        AffinityMode::Performance => class_pools(plan, &performance, Qos::Interactive, aux),
        AffinityMode::Efficiency if efficiency.is_empty() => {
            plan.notes.push(Note::NoEfficiencyCores);
        }
        AffinityMode::Efficiency => class_pools(plan, &efficiency, Qos::Utility, aux),
        AffinityMode::Physical => pinned_pools(plan, first_siblings(topology, allowed), aux),
        AffinityMode::Count(requested) => {
            let requested = requested.get();
            let granted = requested.min(allowed.len());
            if granted < requested {
                plan.notes.push(Note::CountClamped { requested, granted });
            }
            let mut ids = allowed.ids().to_vec();
            crate::rng::shuffle(&mut ids, seed);
            ids.truncate(granted);
            ids.sort_unstable();
            plan.seed = Some(seed);
            pinned_pools(plan, ids, aux);
        }
        AffinityMode::All | AffinityMode::Auto => {}
    }
}

/// Every pool restricted to the class set; compute gets one thread per logical CPU.
fn class_pools(plan: &mut ThreadPlan, set: &CoreSet, qos: Qos, aux: usize) {
    plan.compute = Some(PoolPlan::set(set.len(), set, Some(qos)));
    plan.async_compute = Some(PoolPlan::set(aux, set, Some(qos)));
    plan.io = Some(PoolPlan::set(aux, set, Some(qos)));
}

/// One compute thread pinned to each chosen CPU; IO and async compute restricted
/// to the chosen CPUs.
fn pinned_pools(plan: &mut ThreadPlan, chosen: Vec<usize>, aux: usize) {
    let set = CoreSet::new(chosen.iter().copied());
    plan.compute = Some(PoolPlan {
        pins: chosen.into_iter().map(Pin::Core).collect(),
        qos: None,
    });
    plan.async_compute = Some(PoolPlan::set(aux, &set, None));
    plan.io = Some(PoolPlan::set(aux, &set, None));
}

/// The lowest-SMT-index allowed logical CPU of every physical core, by id.
fn first_siblings(topology: &Topology, allowed: &CoreSet) -> Vec<usize> {
    let mut first = std::collections::BTreeMap::<usize, (u8, usize)>::new();
    for cpu in topology.within(allowed) {
        let entry = first.entry(cpu.core).or_insert((cpu.smt_index, cpu.id));
        if cpu.smt_index < entry.0 {
            *entry = (cpu.smt_index, cpu.id);
        }
    }
    let mut ids: Vec<usize> = first.into_values().map(|(_, id)| id).collect();
    ids.sort_unstable();
    ids
}
