//! Host tests: pin threads per mode on this machine and read the affinity back.
//! Ignored by default (they change real thread affinity); run with
//! `cargo test -p engine-cpu --test host -- --ignored --nocapture`.

use engine_cpu::{
    AffinityMode, CoreSet, Pin, Platform, apply_pin, current_thread_affinity,
    current_thread_cpu_sets, detect_topology, process_allowed_set, resolve,
    restrict_current_thread_hard,
};
use std::{collections::BTreeSet, num::NonZeroUsize, thread};

fn modes() -> Vec<AffinityMode> {
    vec![
        AffinityMode::Auto,
        AffinityMode::All,
        AffinityMode::Count(NonZeroUsize::new(4).unwrap()),
        AffinityMode::Performance,
        AffinityMode::Efficiency,
        AffinityMode::Physical,
    ]
}

/// Read back what a pin did on the calling thread.
fn read_back(pin: &Pin) -> Option<CoreSet> {
    match (pin, Platform::host()) {
        (Pin::Free, _) => None,
        (Pin::Set(_), Platform::Windows) => Some(current_thread_cpu_sets().unwrap()),
        _ => Some(current_thread_affinity().unwrap()),
    }
}

#[test]
#[ignore = "changes real thread affinity; run on a Windows or Linux host"]
fn print_host_topology() {
    let topology = detect_topology().expect("topology");
    let allowed = process_allowed_set(&topology);
    println!("platform {:?}", topology.platform());
    println!(
        "logical {} physical {} allowed {allowed}",
        topology.cpus().len(),
        topology.physical_cores(&topology.all())
    );
    println!("L3 domain sizes (bytes): {:?}", topology.l3_sizes());
    for cpu in topology.cpus() {
        println!(
            "cpu {:>3} core {:>3} smt {} {:?} l3 {:?}",
            cpu.id, cpu.core, cpu.smt_index, cpu.class, cpu.l3
        );
    }
    for mode in modes() {
        println!("{}", resolve(mode, &topology, &allowed, 1));
    }
}

#[test]
#[ignore = "changes real thread affinity; run on a Windows or Linux host"]
fn pins_read_back_per_mode() {
    if !Platform::host().has_affinity() {
        return;
    }
    let topology = detect_topology().expect("topology");
    let allowed = process_allowed_set(&topology);
    for mode in modes() {
        let plan = resolve(mode, &topology, &allowed, 99);
        let mut distinct: Vec<Pin> = Vec::new();
        for pool in [&plan.compute, &plan.async_compute, &plan.io]
            .into_iter()
            .flatten()
        {
            for pin in &pool.pins {
                if !distinct.contains(pin) {
                    distinct.push(pin.clone());
                }
            }
        }
        for pin in distinct {
            let expected = match &pin {
                Pin::Free => None,
                Pin::Set(set) => Some(set.clone()),
                Pin::Core(id) => Some(CoreSet::new([*id])),
            };
            let pin_for_thread = pin.clone();
            let got = thread::spawn(move || {
                let mechanism = apply_pin(&pin_for_thread).expect("pin");
                (mechanism, read_back(&pin_for_thread))
            })
            .join()
            .unwrap();
            assert_eq!(got.1, expected, "{mode}: {pin} via {:?}", got.0);
            println!("{mode}: {pin} -> {:?} ok", got.0);
        }
    }
}

#[test]
#[ignore = "changes real thread affinity; run on a Windows or Linux host"]
fn hard_set_fallback_reads_back_one_group() {
    if !Platform::host().has_affinity() {
        return;
    }
    let topology = detect_topology().expect("topology");
    let allowed = process_allowed_set(&topology);
    let half = CoreSet::new(
        allowed
            .ids()
            .iter()
            .copied()
            .take(allowed.len().div_ceil(2)),
    );
    let got = thread::spawn(move || {
        restrict_current_thread_hard(&half).expect("hard restriction");
        (half, current_thread_affinity().unwrap())
    })
    .join()
    .unwrap();
    let platform = Platform::host();
    let groups: BTreeSet<usize> = got
        .1
        .ids()
        .iter()
        .map(|&id| platform.group_of(id))
        .collect();
    assert_eq!(groups.len(), 1);
    assert!(got.1.ids().iter().all(|id| got.0.contains(*id)));
}

#[test]
#[ignore = "changes real thread affinity; run on a Windows or Linux host"]
fn threads_spawned_after_set_up_keep_the_process_mask() {
    if !Platform::host().has_affinity() {
        return;
    }
    let topology = detect_topology().expect("topology");
    let allowed = process_allowed_set(&topology);
    let first = CoreSet::new([allowed.ids()[0]]);
    let child = thread::spawn(move || {
        // On Windows `auto` restricts the start-up thread with CPU Sets, which a
        // child thread does not inherit.
        if Platform::host() == Platform::Windows {
            apply_pin(&Pin::Set(first)).expect("restrict");
        }
        thread::spawn(|| {
            (
                current_thread_cpu_sets().unwrap(),
                current_thread_affinity().unwrap(),
            )
        })
        .join()
        .unwrap()
    })
    .join()
    .unwrap();
    assert!(child.0.is_empty(), "no selected CPU Sets: {}", child.0);
    if Platform::host() == Platform::Linux {
        assert_eq!(child.1, allowed, "full process mask");
    }
}
