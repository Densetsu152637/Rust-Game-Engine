//! Applying a [`Pin`] to the calling thread, and reading it back.

use crate::{
    plan::{Pin, Qos},
    topology::{CoreSet, Platform},
};
use gdt_cpus::{AffinityMask, ThreadPriority};
use std::fmt;

/// How a restriction reached the OS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mechanism {
    /// Nothing was changed (a free pin, or a platform without affinity).
    Unchanged,
    /// Windows CPU Sets (`SetThreadSelectedCpuSets`): soft, cross-group.
    CpuSets,
    /// Windows hard group affinity (`SetThreadGroupAffinity`), one processor group.
    GroupAffinity,
    /// Linux `sched_setaffinity`.
    SchedAffinity,
}

/// A thread restriction the OS refused or does not support.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinError {
    message: String,
    unsupported: bool,
}

impl PinError {
    fn from_gdt(error: gdt_cpus::Error) -> Self {
        Self {
            unsupported: matches!(error, gdt_cpus::Error::Unsupported(_)),
            message: error.to_string(),
        }
    }
    #[cfg_attr(not(windows), allow(dead_code))]
    fn from_io(error: std::io::Error) -> Self {
        Self {
            message: error.to_string(),
            unsupported: false,
        }
    }
    /// Whether the platform has no such control (macOS affinity, for example).
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        self.unsupported
    }
}

impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "thread affinity: {}", self.message)
    }
}

impl std::error::Error for PinError {}

fn mask(set: &CoreSet) -> AffinityMask {
    AffinityMask::from_cores(set.ids())
}

/// Pin the calling thread to one logical CPU (hard affinity).
///
/// # Errors
///
/// Fails when the OS rejects the id or has no thread affinity (macOS).
pub fn pin_current_thread(id: usize) -> Result<Mechanism, PinError> {
    gdt_cpus::pin_thread_to_core(id).map_err(PinError::from_gdt)?;
    Ok(hard_mechanism())
}

/// Restrict the calling thread to `set`, letting it move among those CPUs.
/// Windows prefers CPU Sets and falls back to group affinity on the group holding
/// most of the set; Linux uses `sched_setaffinity` with the whole set.
///
/// # Errors
///
/// Fails when the set is empty, the OS rejects it, or there is no affinity (macOS).
pub fn restrict_current_thread(set: &CoreSet) -> Result<Mechanism, PinError> {
    if cfg!(windows) && gdt_cpus::set_thread_soft_affinity(&mask(set)).is_ok() {
        return Ok(Mechanism::CpuSets);
    }
    restrict_current_thread_hard(set)
}

/// Restrict the calling thread to `set` with hard affinity only. On Windows the
/// set is cut to the processor group holding most of it (hard affinity is
/// single-group).
///
/// # Errors
///
/// Fails when the set is empty, the OS rejects it, or there is no affinity (macOS).
pub fn restrict_current_thread_hard(set: &CoreSet) -> Result<Mechanism, PinError> {
    let (_, within) = largest_group(set);
    gdt_cpus::set_thread_affinity(&mask(&within)).map_err(PinError::from_gdt)?;
    Ok(hard_mechanism())
}

/// The host processor group holding most of `set` (lowest on a tie) and the part of
/// `set` inside it; hard affinity on Windows is single-group.
pub(crate) fn largest_group(set: &CoreSet) -> (usize, CoreSet) {
    let platform = Platform::host();
    let mut counts = std::collections::BTreeMap::<usize, usize>::new();
    for &id in set.ids() {
        *counts.entry(platform.group_of(id)).or_default() += 1;
    }
    let group = counts
        .iter()
        .max_by_key(|&(group, count)| (*count, std::cmp::Reverse(*group)))
        .map_or(0, |(group, _)| *group);
    let within = CoreSet::new(
        set.ids()
            .iter()
            .copied()
            .filter(|&id| platform.group_of(id) == group),
    );
    (group, within)
}

fn hard_mechanism() -> Mechanism {
    if cfg!(windows) {
        Mechanism::GroupAffinity
    } else {
        Mechanism::SchedAffinity
    }
}

/// Apply `pin` to the calling thread.
///
/// # Errors
///
/// As [`pin_current_thread`] and [`restrict_current_thread`]; a free pin never fails.
pub fn apply_pin(pin: &Pin) -> Result<Mechanism, PinError> {
    match pin {
        Pin::Free => Ok(Mechanism::Unchanged),
        Pin::Set(set) => restrict_current_thread(set),
        Pin::Core(id) => pin_current_thread(*id),
    }
}

/// Set the calling thread's macOS quality-of-service class (a no-op elsewhere).
pub fn apply_qos(qos: Qos) {
    if Platform::host() != Platform::MacOs {
        return;
    }
    let priority = match qos {
        Qos::Interactive => ThreadPriority::Highest,
        Qos::Utility => ThreadPriority::Lowest,
    };
    if let Err(error) = gdt_cpus::set_thread_priority(priority) {
        tracing::warn!("thread QoS {qos:?} not applied: {error}");
    }
}

/// The calling thread's hard affinity (Windows: its processor group's mask).
///
/// # Errors
///
/// Fails when the OS cannot report it or has no affinity (macOS).
pub fn current_thread_affinity() -> Result<CoreSet, PinError> {
    #[cfg(windows)]
    {
        crate::windows_ffi::thread_group_affinity().map_err(PinError::from_io)
    }
    #[cfg(not(windows))]
    {
        let mask = gdt_cpus::current_affinity().map_err(PinError::from_gdt)?;
        Ok(CoreSet::new(mask.iter()))
    }
}

/// The logical CPUs of the calling thread's selected Windows CPU Sets; empty when
/// none are selected. Always empty off Windows.
///
/// # Errors
///
/// Fails when Windows cannot report the CPU Sets.
pub fn current_thread_cpu_sets() -> Result<CoreSet, PinError> {
    #[cfg(windows)]
    {
        crate::windows_ffi::thread_selected_cpu_sets().map_err(PinError::from_io)
    }
    #[cfg(not(windows))]
    {
        Ok(CoreSet::default())
    }
}
