//! The audited FFI of `engine-cpu` (docs/coding-standards.md, Unsafe code): the
//! process affinity mask, the calling thread's group affinity and its selected CPU
//! Sets, and [`ThreadHandle`], a real thread handle the adaptive controller uses to
//! restrict, hint and time pool threads from another thread. `gdt-cpus` covers
//! topology and pinning but exposes none of these reliably (its thread-affinity read
//! fails with `STATUS_INFO_LENGTH_MISMATCH` on Windows 11) and only for the caller.
#![allow(unsafe_code)]

use crate::topology::CoreSet;
use std::{io, time::Duration};
use windows_sys::Win32::{
    Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, FILETIME, HANDLE},
    System::{
        Kernel::PROCESSOR_NUMBER,
        SystemInformation::{
            GROUP_AFFINITY, GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
        },
        Threading::{
            GetCurrentProcess, GetCurrentThread, GetProcessAffinityMask, GetProcessGroupAffinity,
            GetThreadGroupAffinity, GetThreadSelectedCpuSets, GetThreadTimes,
            SetThreadGroupAffinity, SetThreadIdealProcessorEx, SetThreadSelectedCpuSets,
        },
    },
};

/// An owned real handle to one thread (duplicated from the thread's pseudo-handle),
/// valid from any thread until dropped; it keeps the thread object, not the thread,
/// alive, so calls on an exited thread fail cleanly or report its final times.
pub(crate) struct ThreadHandle(HANDLE);

// SAFETY: the value is a process-wide kernel handle, not a pointer to memory; the
// Win32 thread calls made through it are thread-safe, and it is closed once on drop.
unsafe impl Send for ThreadHandle {}
// SAFETY: as for Send; every method takes `&self` and only passes the handle to the OS.
unsafe impl Sync for ThreadHandle {}

impl ThreadHandle {
    /// A real handle to the calling thread.
    pub(crate) fn current() -> io::Result<Self> {
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: the current process and thread pseudo-handles are always valid and
        // need no close; `handle` is a writable out-pointer; DUPLICATE_SAME_ACCESS
        // ignores the access argument.
        let ok = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                GetCurrentThread(),
                GetCurrentProcess(),
                &mut handle,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }

    /// Kernel plus user CPU time the thread has used.
    pub(crate) fn cpu_time(&self) -> io::Result<Duration> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: `self.0` is an open thread handle; the four out-pointers are
        // valid, writable FILETIME locals.
        let ok =
            unsafe { GetThreadTimes(self.0, &mut created, &mut exited, &mut kernel, &mut user) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let ticks =
            |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        // FILETIME counts 100 ns intervals.
        Ok(Duration::from_nanos(
            (ticks(kernel) + ticks(user)).saturating_mul(100),
        ))
    }

    /// Select these CPU Set ids for the thread; an empty slice clears the selection.
    pub(crate) fn select_cpu_sets(&self, ids: &[u32]) -> io::Result<()> {
        let pointer = if ids.is_empty() {
            std::ptr::null()
        } else {
            ids.as_ptr()
        };
        let count = u32::try_from(ids.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        // SAFETY: `self.0` is an open thread handle; `pointer` is null with count 0,
        // or points to `count` readable u32 ids.
        let ok = unsafe { SetThreadSelectedCpuSets(self.0, pointer, count) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Hard affinity: the logical CPUs `mask` of processor `group`.
    pub(crate) fn set_group_affinity(&self, group: u16, mask: usize) -> io::Result<()> {
        let affinity = GROUP_AFFINITY {
            Mask: mask,
            Group: group,
            Reserved: [0; 3],
        };
        // SAFETY: `self.0` is an open thread handle; `affinity` is a valid
        // GROUP_AFFINITY; a null previous-affinity pointer is allowed.
        let ok = unsafe { SetThreadGroupAffinity(self.0, &affinity, std::ptr::null_mut()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Scheduling hint: prefer logical CPU `id` (OS id: group * 64 + index).
    pub(crate) fn set_ideal_processor(&self, id: usize) -> io::Result<()> {
        let number = PROCESSOR_NUMBER {
            Group: u16::try_from(id / 64).map_err(|_| io::ErrorKind::InvalidInput)?,
            Number: (id % 64) as u8,
            Reserved: 0,
        };
        // SAFETY: `self.0` is an open thread handle; `number` is a valid
        // PROCESSOR_NUMBER; a null previous-processor pointer is allowed.
        let ok = unsafe { SetThreadIdealProcessorEx(self.0, &number, std::ptr::null_mut()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for ThreadHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from DuplicateHandle and is closed exactly once, here.
        unsafe { CloseHandle(self.0) };
    }
}

/// The CPU Set ids of the logical CPUs in `set` (CPUs without one are skipped).
pub(crate) fn cpu_set_ids(set: &CoreSet) -> io::Result<Vec<u32>> {
    let map = cpu_set_map()?;
    Ok(set
        .ids()
        .iter()
        .filter_map(|cpu| {
            map.iter()
                .find(|(_, os)| os == cpu)
                .map(|&(set_id, _)| set_id)
        })
        .collect())
}

/// The process's allowed logical CPUs, or `None` when the process spans several
/// processor groups (its affinity is then every CPU of those groups).
pub(crate) fn process_affinity() -> io::Result<ProcessAffinity> {
    let mut count: u16 = 0;
    // SAFETY: a null array with count 0 only asks for the group count, which the
    // call writes to `count`; the pseudo-handle from GetCurrentProcess needs no close.
    unsafe { GetProcessGroupAffinity(GetCurrentProcess(), &mut count, std::ptr::null_mut()) };
    let mut groups = vec![0_u16; usize::from(count.max(1))];
    let mut written = groups.len() as u16;
    // SAFETY: `groups` holds `written` u16 slots; the call writes at most that many
    // group numbers and stores the number written in `written`.
    let ok =
        unsafe { GetProcessGroupAffinity(GetCurrentProcess(), &mut written, groups.as_mut_ptr()) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    groups.truncate(usize::from(written));
    if groups.len() != 1 {
        return Ok(ProcessAffinity::Groups(groups));
    }
    let (mut process, mut system) = (0_usize, 0_usize);
    // SAFETY: both out-pointers are valid, writable usize locals.
    let ok = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if process == 0 {
        return Ok(ProcessAffinity::Groups(groups));
    }
    Ok(ProcessAffinity::Mask(mask_ids(groups[0], process)))
}

/// The calling thread's hard affinity: its processor group's mask as OS ids.
pub(crate) fn thread_group_affinity() -> io::Result<CoreSet> {
    let mut affinity = GROUP_AFFINITY {
        Mask: 0,
        Group: 0,
        Reserved: [0; 3],
    };
    // SAFETY: `affinity` is a valid, writable GROUP_AFFINITY; the pseudo-handle from
    // GetCurrentThread needs no close.
    let ok = unsafe { GetThreadGroupAffinity(GetCurrentThread(), &mut affinity) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(mask_ids(affinity.Group, affinity.Mask))
}

fn mask_ids(group: u16, mask: usize) -> CoreSet {
    let base = usize::from(group) * 64;
    CoreSet::new(
        (0..usize::BITS as usize)
            .filter(|bit| (mask >> bit) & 1 == 1)
            .map(|bit| base + bit),
    )
}

/// What the OS reports about the process's CPUs.
pub(crate) enum ProcessAffinity {
    /// The process runs in one group with this mask (OS logical CPU ids).
    Mask(CoreSet),
    /// The process spans these groups; every CPU in them is allowed.
    Groups(Vec<u16>),
}

/// Logical CPU ids of the calling thread's selected CPU Sets (empty: none selected,
/// the thread may run on any CPU of the process).
pub(crate) fn thread_selected_cpu_sets() -> io::Result<CoreSet> {
    let mut needed: u32 = 0;
    // SAFETY: a null buffer of length 0 only queries the id count into `needed`;
    // the pseudo-handle from GetCurrentThread needs no close.
    unsafe { GetThreadSelectedCpuSets(GetCurrentThread(), std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Ok(CoreSet::default());
    }
    let mut ids = vec![0_u32; needed as usize];
    // SAFETY: `ids` has room for `needed` u32 values, the length passed.
    let ok = unsafe {
        GetThreadSelectedCpuSets(GetCurrentThread(), ids.as_mut_ptr(), needed, &mut needed)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    ids.truncate(needed as usize);
    let map = cpu_set_map()?;
    Ok(CoreSet::new(ids.iter().filter_map(|id| {
        map.iter().find(|(set, _)| set == id).map(|&(_, cpu)| cpu)
    })))
}

/// (CPU Set id, OS logical CPU id) for every CPU Set of the system.
fn cpu_set_map() -> io::Result<Vec<(u32, usize)>> {
    let mut length: u32 = 0;
    // SAFETY: a null buffer of length 0 only queries the needed byte length.
    unsafe {
        GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut length, GetCurrentProcess(), 0)
    };
    // u64 words keep the buffer aligned for SYSTEM_CPU_SET_INFORMATION (8-byte aligned).
    let mut words = vec![0_u64; (length as usize).div_ceil(8)];
    // SAFETY: the buffer is `words.len() * 8 >= length` bytes, 8-byte aligned, and the
    // call writes at most `length` bytes of records into it.
    let ok = unsafe {
        GetSystemCpuSetInformation(
            words.as_mut_ptr().cast::<SYSTEM_CPU_SET_INFORMATION>(),
            length,
            &mut length,
            GetCurrentProcess(),
            0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(parse_cpu_sets(&words, length as usize))
}

/// Walk the variable-size records: Size u32, Type u32, then for CPU Set records
/// Id u32, Group u16, LogicalProcessorIndex u8 (little endian).
fn parse_cpu_sets(words: &[u64], length: usize) -> Vec<(u32, usize)> {
    let mut map = Vec::new();
    let mut offset = 0;
    while offset + 16 <= length && offset % 8 == 0 {
        let (head, body) = (words[offset / 8], words[offset / 8 + 1]);
        let size = (head & 0xFFFF_FFFF) as usize;
        if size < 16 || offset + size > length {
            break;
        }
        if head >> 32 == 0 {
            let id = (body & 0xFFFF_FFFF) as u32;
            let group = ((body >> 32) & 0xFFFF) as usize;
            let index = ((body >> 48) & 0xFF) as usize;
            map.push((id, group * 64 + index));
        }
        offset += size;
    }
    map
}
