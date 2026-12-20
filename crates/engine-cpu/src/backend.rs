//! The topology and calling-thread affinity backend: `gdt-cpus` everywhere it
//! builds. `gdt-cpus` refuses to compile for Intel macOS (`x86_64-apple-darwin`,
//! needed for the universal macOS bundle), so there detection fails with a clear
//! reason (start-up then applies `all`) and every thread control is unsupported.

use crate::{
    pin::PinError,
    plan::Qos,
    topology::{CoreSet, LogicalCpu},
};

/// Why topology detection is unavailable on Intel macOS.
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "x86_64")),
    allow(dead_code)
)]
pub(crate) const INTEL_MAC_REASON: &str = "no topology backend on Intel macOS (gdt-cpus supports Apple silicon only); every pool at bevy defaults, nothing pinned";

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
mod imp {
    use super::{CoreSet, LogicalCpu, PinError, Qos};
    use crate::topology::CoreClass;
    use gdt_cpus::{AffinityMask, CoreKind, CpuInfo, Lp, ThreadPriority};

    fn error(error: gdt_cpus::Error) -> PinError {
        PinError::new(
            error.to_string(),
            matches!(error, gdt_cpus::Error::Unsupported(_)),
        )
    }

    fn mask(set: &CoreSet) -> AffinityMask {
        AffinityMask::from_cores(set.ids())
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

    /// Logical CPUs and L3 domain sizes as the OS reports them.
    pub(crate) fn detect() -> Result<(Vec<LogicalCpu>, Vec<u64>), String> {
        let info = CpuInfo::detect().map_err(|error| error.to_string())?;
        let l3_sizes = info
            .l3_domains
            .iter()
            .map(|domain| domain.size_bytes)
            .collect();
        Ok((info.lps.iter().map(logical_cpu).collect(), l3_sizes))
    }

    pub(crate) fn pin_to_core(id: usize) -> Result<(), PinError> {
        gdt_cpus::pin_thread_to_core(id).map_err(error)
    }

    pub(crate) fn soft_restrict(set: &CoreSet) -> Result<(), PinError> {
        gdt_cpus::set_thread_soft_affinity(&mask(set)).map_err(error)
    }

    pub(crate) fn hard_restrict(set: &CoreSet) -> Result<(), PinError> {
        gdt_cpus::set_thread_affinity(&mask(set)).map_err(error)
    }

    pub(crate) fn set_qos(qos: Qos) -> Result<(), PinError> {
        let priority = match qos {
            Qos::Interactive => ThreadPriority::Highest,
            Qos::Utility => ThreadPriority::Lowest,
        };
        gdt_cpus::set_thread_priority(priority)
            .map(|_| ())
            .map_err(error)
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) fn current_affinity() -> Result<CoreSet, PinError> {
        let mask = gdt_cpus::current_affinity().map_err(error)?;
        Ok(CoreSet::new(mask.iter()))
    }
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
mod imp {
    use super::{CoreSet, INTEL_MAC_REASON, LogicalCpu, PinError, Qos};

    fn unsupported() -> PinError {
        PinError::new("not supported on Intel macOS".to_owned(), true)
    }

    pub(crate) fn detect() -> Result<(Vec<LogicalCpu>, Vec<u64>), String> {
        Err(INTEL_MAC_REASON.to_owned())
    }

    pub(crate) fn pin_to_core(_id: usize) -> Result<(), PinError> {
        Err(unsupported())
    }

    pub(crate) fn soft_restrict(_set: &CoreSet) -> Result<(), PinError> {
        Err(unsupported())
    }

    pub(crate) fn hard_restrict(_set: &CoreSet) -> Result<(), PinError> {
        Err(unsupported())
    }

    pub(crate) fn set_qos(_qos: Qos) -> Result<(), PinError> {
        Err(unsupported())
    }

    pub(crate) fn current_affinity() -> Result<CoreSet, PinError> {
        Err(unsupported())
    }
}

#[cfg(not(windows))]
pub(crate) use imp::current_affinity;
pub(crate) use imp::{detect, hard_restrict, pin_to_core, set_qos, soft_restrict};
