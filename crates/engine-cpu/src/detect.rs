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
    let cpus: Vec<LogicalCpu> = info.lps.iter().map(logical_cpu).collect();
    #[cfg(target_os = "linux")]
    let cpus = linux_hybrid_classes(cpus);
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

/// Linux Intel hybrids expose neither `topology/core_type` nor `cpu_capacity`, which
/// `gdt-cpus` reads for the core class, so every CPU arrives as Performance. When no
/// CPU was classed Efficiency, the perf PMU device lists (`/sys/devices/cpu_atom/cpus`
/// for E cores, `/sys/devices/cpu_core/cpus` for P cores) decide instead. Either file
/// missing or unparsable leaves the classes as detected.
#[cfg(target_os = "linux")]
fn linux_hybrid_classes(mut cpus: Vec<LogicalCpu>) -> Vec<LogicalCpu> {
    if cpus.iter().any(|cpu| cpu.class == CoreClass::Efficiency) {
        return cpus;
    }
    let read = |path: &str| {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| parse_cpu_list(&text))
    };
    let (Some(atom), Some(core)) = (
        read("/sys/devices/cpu_atom/cpus"),
        read("/sys/devices/cpu_core/cpus"),
    ) else {
        return cpus;
    };
    if apply_hybrid_lists(&mut cpus, &atom, &core) {
        tracing::info!("core classes from /sys/devices/cpu_atom and cpu_core");
    }
    cpus
}

/// Classes the CPUs listed in `atom` as Efficiency and those in `core` as
/// Performance; CPUs in neither keep their class. Returns false, changing nothing,
/// when either list is empty or no listed CPU is in `atom`.
#[cfg(any(test, target_os = "linux"))]
fn apply_hybrid_lists(cpus: &mut [LogicalCpu], atom: &[usize], core: &[usize]) -> bool {
    if core.is_empty() || !cpus.iter().any(|cpu| atom.contains(&cpu.id)) {
        return false;
    }
    for cpu in cpus {
        if atom.contains(&cpu.id) {
            cpu.class = CoreClass::Efficiency;
        } else if core.contains(&cpu.id) {
            cpu.class = CoreClass::Performance;
        }
    }
    true
}

/// Parses a sysfs CPU list such as `0-7,16-23` (trailing newline allowed). `None`
/// when the text is empty or any entry is malformed or a reversed range.
#[cfg(any(test, target_os = "linux"))]
fn parse_cpu_list(text: &str) -> Option<Vec<usize>> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut ids = Vec::new();
    for entry in text.split(',') {
        let entry = entry.trim();
        match entry.split_once('-') {
            Some((first, last)) => {
                let first: usize = first.parse().ok()?;
                let last: usize = last.parse().ok()?;
                if last < first {
                    return None;
                }
                ids.extend(first..=last);
            }
            None => ids.push(entry.parse().ok()?),
        }
    }
    Some(ids)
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

#[cfg(test)]
mod tests {
    use super::{apply_hybrid_lists, parse_cpu_list};
    use crate::topology::{CoreClass, LogicalCpu};

    #[test]
    fn parses_ranges_and_singles() {
        let expected: Vec<usize> = (0..=7).chain(16..=23).collect();
        assert_eq!(parse_cpu_list("0-7,16-23\n"), Some(expected));
        assert_eq!(parse_cpu_list("3"), Some(vec![3]));
        assert_eq!(parse_cpu_list("0,2,4-5"), Some(vec![0, 2, 4, 5]));
    }

    #[test]
    fn rejects_malformed_lists() {
        assert_eq!(parse_cpu_list(""), None);
        assert_eq!(parse_cpu_list("\n"), None);
        assert_eq!(parse_cpu_list("7-3"), None);
        assert_eq!(parse_cpu_list("0-"), None);
        assert_eq!(parse_cpu_list("a,1"), None);
        assert_eq!(parse_cpu_list("1,,2"), None);
    }

    fn performance(id: usize) -> LogicalCpu {
        LogicalCpu {
            id,
            core: id,
            class: CoreClass::Performance,
            smt_index: 0,
            l3: Some(0),
        }
    }

    #[test]
    fn applies_atom_and_core_lists() {
        let mut cpus: Vec<LogicalCpu> = (0..4).map(performance).collect();
        assert!(apply_hybrid_lists(&mut cpus, &[2, 3], &[0, 1]));
        let classes: Vec<CoreClass> = cpus.iter().map(|cpu| cpu.class).collect();
        assert_eq!(
            classes,
            [
                CoreClass::Performance,
                CoreClass::Performance,
                CoreClass::Efficiency,
                CoreClass::Efficiency,
            ]
        );
    }

    #[test]
    fn ignores_lists_that_match_nothing() {
        let mut cpus: Vec<LogicalCpu> = (0..4).map(performance).collect();
        assert!(!apply_hybrid_lists(&mut cpus, &[8, 9], &[0, 1]));
        assert!(!apply_hybrid_lists(&mut cpus, &[2, 3], &[]));
        assert!(cpus.iter().all(|cpu| cpu.class == CoreClass::Performance));
    }
}
