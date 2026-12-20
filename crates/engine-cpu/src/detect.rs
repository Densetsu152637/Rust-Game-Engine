//! Host detection: the CPU topology and the CPUs this process may use.

use crate::topology::{CoreClass, CoreSet, LogicalCpu, Platform, Topology};
use gdt_cpus::{CoreKind, CpuInfo, Lp};
use std::fmt;

/// Host topology detection failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectError(String);

impl fmt::Display for DetectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CPU topology detection: {}", self.0)
    }
}

impl std::error::Error for DetectError {}

/// Detect the host's topology (Windows `GetLogicalProcessorInformationEx`, Linux
/// sysfs, macOS sysctl, through `gdt-cpus`). Trusts only what the OS reports: a
/// virtual machine without SMT data has one logical CPU per physical core.
///
/// # Errors
///
/// Fails when the OS interfaces cannot be read or report no CPUs.
pub fn detect_topology() -> Result<Topology, DetectError> {
    let info = CpuInfo::detect().map_err(|error| DetectError(error.to_string()))?;
    let l3_sizes = info
        .l3_domains
        .iter()
        .map(|domain| domain.size_bytes)
        .collect();
    let cpus = info.lps.iter().map(logical_cpu).collect();
    Topology::new(Platform::host(), cpus, l3_sizes).map_err(|error| DetectError(error.to_string()))
}

fn logical_cpu(lp: &Lp) -> LogicalCpu {
    LogicalCpu {
        id: usize::from(lp.os_id),
        core: usize::from(lp.core),
        // `Unknown` only appears on mixed machines the library could not rank;
        // treating it as a performance core keeps it usable by every mode.
        class: match lp.kind {
            CoreKind::Efficiency | CoreKind::LpEfficiency => CoreClass::Efficiency,
            _ => CoreClass::Performance,
        },
        smt_index: lp.smt_index,
        l3: (lp.l3_domain != Lp::NO_L3).then_some(usize::from(lp.l3_domain)),
    }
}

/// The logical CPUs this process may run on: the process affinity mask on Windows
/// (every CPU of its groups when it spans several), `sched_getaffinity` on Linux
/// (which reflects cgroup cpusets; read on the calling thread, so call it before
/// that thread is restricted), every CPU elsewhere. Unreadable masks mean every CPU.
#[must_use]
pub fn process_allowed_set(topology: &Topology) -> CoreSet {
    let all = topology.all();
    let reported = match topology.platform() {
        Platform::Windows => windows_allowed(topology),
        Platform::Linux => crate::pin::current_thread_affinity().ok(),
        Platform::MacOs | Platform::Other => None,
    };
    match reported {
        Some(set) => CoreSet::new(set.ids().iter().copied().filter(|&id| all.contains(id))),
        None => all,
    }
}

#[cfg(windows)]
fn windows_allowed(topology: &Topology) -> Option<CoreSet> {
    use crate::windows_ffi::{ProcessAffinity, process_affinity};
    match process_affinity() {
        Ok(ProcessAffinity::Mask(mask)) => {
            let platform = topology.platform();
            let groups: std::collections::BTreeSet<usize> = topology
                .cpus()
                .iter()
                .map(|cpu| platform.group_of(cpu.id))
                .collect();
            let group = mask.ids().first().map(|&id| platform.group_of(id));
            let whole_group = topology
                .cpus()
                .iter()
                .filter(|cpu| Some(platform.group_of(cpu.id)) == group)
                .all(|cpu| mask.contains(cpu.id));
            // Windows 11 processes span every group by default but report only
            // their primary group's mask; a full primary group on a multi-group
            // machine is read as unrestricted.
            if groups.len() > 1 && whole_group {
                None
            } else {
                Some(mask)
            }
        }
        Ok(ProcessAffinity::Groups(groups)) => Some(CoreSet::new(
            topology
                .cpus()
                .iter()
                .filter(|cpu| {
                    groups
                        .iter()
                        .any(|&group| usize::from(group) == topology.platform().group_of(cpu.id))
                })
                .map(|cpu| cpu.id),
        )),
        Err(error) => {
            tracing::warn!("process affinity unreadable, using every CPU: {error}");
            None
        }
    }
}

#[cfg(not(windows))]
fn windows_allowed(_topology: &Topology) -> Option<CoreSet> {
    None
}
