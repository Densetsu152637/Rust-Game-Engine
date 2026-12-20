//! A CPU topology as plain data: logical CPUs, their physical cores, core class and
//! L3 cache domain. Built from the host by [`crate::detect_topology`] or written out
//! by hand (recorded topologies in tests).

use std::{collections::BTreeSet, fmt};

/// The operating-system family; it decides how a core set is applied to a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Platform {
    /// Windows: logical CPU ids are `group * 64 + index` within a processor group.
    Windows,
    /// Linux: `sched_setaffinity` addresses every logical CPU directly.
    Linux,
    /// macOS: no hard affinity; only quality-of-service classes.
    MacOs,
    /// Anything else: no affinity control.
    Other,
}

impl Platform {
    /// The platform this binary was built for.
    #[must_use]
    pub fn host() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Other
        }
    }

    /// Whether threads can be restricted to cores (Windows and Linux).
    #[must_use]
    pub fn has_affinity(self) -> bool {
        matches!(self, Self::Windows | Self::Linux)
    }

    /// The Windows processor group of a logical CPU id (always 0 elsewhere).
    #[must_use]
    pub fn group_of(self, id: usize) -> usize {
        match self {
            Self::Windows => id / 64,
            _ => 0,
        }
    }
}

/// The performance class of a physical core.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoreClass {
    /// A performance core (Intel P-core, Apple P, ARM big). Homogeneous CPUs are
    /// all performance cores.
    Performance,
    /// An efficiency core (Intel E-core or LP E-core, Apple E, AMD dense core,
    /// ARM LITTLE).
    Efficiency,
}

/// One logical CPU (hardware thread) as the OS numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogicalCpu {
    /// OS logical CPU id, the id affinity masks address.
    pub id: usize,
    /// Physical core index, unique across the machine; SMT siblings share it.
    pub core: usize,
    /// Class of the physical core.
    pub class: CoreClass,
    /// 0 for the first SMT sibling of its core.
    pub smt_index: u8,
    /// Index into [`Topology::l3_sizes`], or `None` when the OS reports no L3.
    pub l3: Option<usize>,
}

/// A sorted set of distinct OS logical CPU ids.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CoreSet(Vec<usize>);

impl CoreSet {
    /// The set of the given ids (duplicates removed, sorted).
    #[must_use]
    pub fn new(ids: impl IntoIterator<Item = usize>) -> Self {
        let set: BTreeSet<usize> = ids.into_iter().collect();
        Self(set.into_iter().collect())
    }
    /// The ids in ascending order.
    #[must_use]
    pub fn ids(&self) -> &[usize] {
        &self.0
    }
    /// Number of logical CPUs in the set.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// Whether the set is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Whether `id` is in the set.
    #[must_use]
    pub fn contains(&self, id: usize) -> bool {
        self.0.binary_search(&id).is_ok()
    }
}

impl fmt::Display for CoreSet {
    /// Compact ranges, for example `0-15,24`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut index = 0;
        while index < self.0.len() {
            let start = self.0[index];
            let mut end = start;
            while index + 1 < self.0.len() && self.0[index + 1] == end + 1 {
                index += 1;
                end += 1;
            }
            if start != self.0[0] {
                f.write_str(",")?;
            }
            if start == end {
                write!(f, "{start}")?;
            } else {
                write!(f, "{start}-{end}")?;
            }
            index += 1;
        }
        Ok(())
    }
}

/// Why a [`Topology`] could not be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopologyError(String);

impl fmt::Display for TopologyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid CPU topology: {}", self.0)
    }
}

impl std::error::Error for TopologyError {}

/// The logical CPUs of a machine, sorted by id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topology {
    platform: Platform,
    cpus: Vec<LogicalCpu>,
    l3_sizes: Vec<u64>,
}

impl Topology {
    /// A topology from its logical CPUs and L3 domain sizes in bytes (0 = unknown).
    ///
    /// # Errors
    ///
    /// Fails when there are no CPUs, an id repeats, or a CPU names an L3 domain
    /// outside `l3_sizes`.
    pub fn new(
        platform: Platform,
        mut cpus: Vec<LogicalCpu>,
        l3_sizes: Vec<u64>,
    ) -> Result<Self, TopologyError> {
        if cpus.is_empty() {
            return Err(TopologyError("no logical CPUs".into()));
        }
        cpus.sort_unstable_by_key(|cpu| cpu.id);
        if let Some(pair) = cpus.windows(2).find(|pair| pair[0].id == pair[1].id) {
            return Err(TopologyError(format!(
                "logical CPU {} listed twice",
                pair[0].id
            )));
        }
        if let Some(cpu) = cpus
            .iter()
            .find(|cpu| cpu.l3.is_some_and(|l3| l3 >= l3_sizes.len()))
        {
            return Err(TopologyError(format!(
                "logical CPU {} names an unknown L3 domain",
                cpu.id
            )));
        }
        Ok(Self {
            platform,
            cpus,
            l3_sizes,
        })
    }

    /// The platform the topology belongs to.
    #[must_use]
    pub fn platform(&self) -> Platform {
        self.platform
    }
    /// Every logical CPU, sorted by id.
    #[must_use]
    pub fn cpus(&self) -> &[LogicalCpu] {
        &self.cpus
    }
    /// L3 domain sizes in bytes, by domain index; 0 means unknown.
    #[must_use]
    pub fn l3_sizes(&self) -> &[u64] {
        &self.l3_sizes
    }
    /// Every logical CPU id.
    #[must_use]
    pub fn all(&self) -> CoreSet {
        CoreSet::new(self.cpus.iter().map(|cpu| cpu.id))
    }
    /// The logical CPUs whose id is in `set`.
    pub fn within<'a>(&'a self, set: &'a CoreSet) -> impl Iterator<Item = &'a LogicalCpu> + 'a {
        self.cpus.iter().filter(|cpu| set.contains(cpu.id))
    }
    /// The ids in `set` whose core has class `class`.
    #[must_use]
    pub fn class_set(&self, set: &CoreSet, class: CoreClass) -> CoreSet {
        CoreSet::new(
            self.within(set)
                .filter(|cpu| cpu.class == class)
                .map(|cpu| cpu.id),
        )
    }
    /// Number of distinct physical cores with at least one logical CPU in `set`.
    #[must_use]
    pub fn physical_cores(&self, set: &CoreSet) -> usize {
        self.within(set)
            .map(|cpu| cpu.core)
            .collect::<BTreeSet<_>>()
            .len()
    }
}
