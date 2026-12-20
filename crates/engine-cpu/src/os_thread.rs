//! [`OsThread`]: a pool thread as seen from another thread, so the adaptive
//! controller can restrict it, hint it and read its CPU time after it was spawned.
//! Windows uses a duplicated real thread handle (`windows_ffi`), Linux the kernel
//! thread id (`sched_setaffinity(tid)` through `rustix`, CPU time from
//! `/proc/self/task/<tid>/schedstat`); other platforms have no such control.

use crate::topology::CoreSet;
use std::{io, time::Duration};

/// A registered thread's OS identity, usable from any thread.
pub(crate) struct OsThread {
    #[cfg(windows)]
    handle: crate::windows_ffi::ThreadHandle,
    /// Processor group of a hard-affinity fallback still in force (Windows).
    #[cfg(windows)]
    hard_group: std::sync::Mutex<Option<u16>>,
    #[cfg(target_os = "linux")]
    tid: rustix::thread::Pid,
}

impl OsThread {
    /// The calling thread.
    ///
    /// # Errors
    ///
    /// Fails when the OS cannot provide a cross-thread identity, or on platforms
    /// without one (`Unsupported`).
    pub(crate) fn current() -> io::Result<Self> {
        #[cfg(windows)]
        {
            Ok(Self {
                handle: crate::windows_ffi::ThreadHandle::current()?,
                hard_group: std::sync::Mutex::new(None),
            })
        }
        #[cfg(target_os = "linux")]
        {
            Ok(Self {
                tid: rustix::thread::gettid(),
            })
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    /// Restrict the thread to `set`, or lift the restriction (`None`: every CPU of
    /// `allowed`, the process's allowed set). Windows selects CPU Sets and falls back
    /// to hard group affinity; Linux sets the thread's affinity mask.
    ///
    /// # Errors
    ///
    /// Fails when the OS rejects the change.
    pub(crate) fn restrict(&self, set: Option<&CoreSet>, allowed: &CoreSet) -> io::Result<()> {
        #[cfg(windows)]
        {
            self.restrict_windows(set, allowed)
        }
        #[cfg(target_os = "linux")]
        {
            let target = set.unwrap_or(allowed);
            let mut mask = rustix::thread::CpuSet::new();
            for &id in target.ids() {
                if id < rustix::thread::CpuSet::MAX_CPU {
                    mask.set(id);
                }
            }
            rustix::thread::sched_setaffinity(Some(self.tid), &mask)?;
            Ok(())
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = (set, allowed);
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    #[cfg(windows)]
    fn restrict_windows(&self, set: Option<&CoreSet>, allowed: &CoreSet) -> io::Result<()> {
        let mut hard_group = self
            .hard_group
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(set) = set else {
            self.handle.select_cpu_sets(&[])?;
            return self.restore_hard(&mut hard_group, allowed);
        };
        let selected = crate::windows_ffi::cpu_set_ids(set).and_then(|ids| {
            // No CPU Set for a non-empty set: selecting nothing would clear the
            // restriction, so fail and fall back to hard affinity instead.
            if ids.is_empty() && !set.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "no CPU Set for the requested CPUs",
                ));
            }
            self.handle.select_cpu_sets(&ids)
        });
        if selected.is_ok() {
            return self.restore_hard(&mut hard_group, allowed);
        }
        let (group, within) = crate::pin::largest_group(set);
        let group = u16::try_from(group).map_err(|_| io::ErrorKind::InvalidInput)?;
        self.handle
            .set_group_affinity(group, group_mask(&within, group))?;
        *hard_group = Some(group);
        Ok(())
    }

    /// Lift a hard-affinity fallback still in force back to `allowed`; the group
    /// is forgotten only once the restore succeeded, so a failure is retried.
    #[cfg(windows)]
    fn restore_hard(&self, hard_group: &mut Option<u16>, allowed: &CoreSet) -> io::Result<()> {
        if let Some(group) = *hard_group {
            self.handle
                .set_group_affinity(group, group_mask(allowed, group))?;
            *hard_group = None;
        }
        Ok(())
    }

    /// Kernel plus user CPU time the thread has used.
    ///
    /// # Errors
    ///
    /// Fails when the OS cannot report it (or `Unsupported`).
    pub(crate) fn cpu_time(&self) -> io::Result<Duration> {
        #[cfg(windows)]
        {
            self.handle.cpu_time()
        }
        #[cfg(target_os = "linux")]
        {
            let path = format!("/proc/self/task/{}/schedstat", self.tid.as_raw_nonzero());
            let text = std::fs::read_to_string(path)?;
            let nanos = text
                .split_whitespace()
                .next()
                .and_then(|field| field.parse::<u64>().ok())
                .ok_or(io::ErrorKind::InvalidData)?;
            Ok(Duration::from_nanos(nanos))
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    /// Hint the scheduler to prefer logical CPU `id` (Windows ideal processor).
    /// Returns `false` where the OS has no such hint (Linux, macOS): nothing changes.
    ///
    /// # Errors
    ///
    /// Fails when the OS rejects the hint.
    pub(crate) fn hint_cpu(&self, id: usize) -> io::Result<bool> {
        #[cfg(windows)]
        {
            self.handle.set_ideal_processor(id)?;
            Ok(true)
        }
        #[cfg(not(windows))]
        {
            let _ = id;
            Ok(false)
        }
    }
}

/// The affinity mask of the CPUs of `set` inside processor `group`.
#[cfg(windows)]
fn group_mask(set: &CoreSet, group: u16) -> usize {
    let base = usize::from(group) * 64;
    set.ids()
        .iter()
        .filter(|&&id| id >= base && id < base + 64)
        .fold(0, |mask, &id| mask | (1 << (id - base)))
}
