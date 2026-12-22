//! Pure resolution of an [`AffinityMode`] to a [`ThreadPlan`] on a [`Topology`]:
//! pool sizes and the cores each worker thread may use. Nothing here touches the host.

use crate::{
    auto, explicit,
    mode::AffinityMode,
    topology::{CoreSet, Platform, Topology},
};
use std::fmt;

/// Where one thread may run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pin {
    /// No affinity change: the OS schedules the thread anywhere the process may run.
    Free,
    /// Restricted to a set of logical CPUs; the thread may move among them.
    /// Windows applies CPU Sets (group affinity as fallback), Linux `sched_setaffinity`.
    Set(CoreSet),
    /// Pinned to one logical CPU (hard affinity).
    Core(usize),
}

impl fmt::Display for Pin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Free => f.write_str("free"),
            Self::Set(set) => write!(f, "set {set}"),
            Self::Core(id) => write!(f, "core {id}"),
        }
    }
}

/// macOS quality-of-service class for a pool's threads (ignored elsewhere).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Qos {
    /// User-interactive: the scheduler prefers performance cores.
    Interactive,
    /// Utility: the scheduler prefers efficiency cores.
    Utility,
}

/// The threads of one task pool, one [`Pin`] per thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolPlan {
    /// One entry per worker thread; never empty.
    pub pins: Vec<Pin>,
    /// macOS quality-of-service class, applied when there is no affinity control.
    pub qos: Option<Qos>,
}

impl PoolPlan {
    /// `threads` (at least 1) unrestricted threads.
    #[must_use]
    pub fn free(threads: usize) -> Self {
        Self {
            pins: vec![Pin::Free; threads.max(1)],
            qos: None,
        }
    }
    /// `threads` (at least 1) threads restricted to `set`.
    #[must_use]
    pub fn set(threads: usize, set: &CoreSet, qos: Option<Qos>) -> Self {
        Self {
            pins: vec![Pin::Set(set.clone()); threads.max(1)],
            qos,
        }
    }
    /// Number of worker threads.
    #[must_use]
    pub fn threads(&self) -> usize {
        self.pins.len()
    }
}

impl fmt::Display for PoolPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let first = &self.pins[0];
        if self.pins.iter().all(|pin| pin == first) {
            write!(f, "{} threads {first}", self.threads())
        } else {
            let cores: Vec<String> = self.pins.iter().map(ToString::to_string).collect();
            write!(f, "{} threads [{}]", self.threads(), cores.join(", "))
        }
    }
}

/// The CPU shape `auto` resolves against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Architecture {
    /// One core class and one L3 domain, or a shape treated as such.
    Uniform,
    /// Performance and efficiency cores.
    Hybrid,
    /// Several L3 domains of unequal size (AMD X3D dual-CCD); `large` has the most cache.
    AsymmetricCache {
        /// Index of the largest L3 domain.
        large: usize,
    },
    /// Several equal L3 domains (ordinary dual-CCD, multi-socket).
    SplitCache,
}

impl fmt::Display for Architecture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uniform => f.write_str("uniform"),
            Self::Hybrid => f.write_str("hybrid P/E"),
            Self::AsymmetricCache { large } => write!(f, "asymmetric L3 (large domain {large})"),
            Self::SplitCache => f.write_str("split equal L3"),
        }
    }
}

/// A fallback or adjustment made while resolving; logged at start-up.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Note {
    /// The allowed set shares no CPU with the topology; every CPU is used.
    AllowedSetEmpty,
    /// `performance` on a CPU with one core class is the same as `all`.
    SingleCoreClass,
    /// `efficiency` found no efficiency cores and fell back to `all`.
    NoEfficiencyCores,
    /// `performance` found no allowed performance cores and fell back to `all`.
    NoPerformanceCores,
    /// `count(n)` asked for more cores than the allowed set has.
    CountClamped {
        /// The requested count.
        requested: usize,
        /// The count used.
        granted: usize,
    },
    /// `auto`: fewer than 4 physical cores in the fast cluster; treated as uniform.
    SmallFastCluster {
        /// Physical cores in the performance cores or the large L3 domain.
        physical: usize,
    },
    /// `auto`: several L3 domains with an unknown size; treated as uniform.
    L3SizesUnknown,
    /// `auto`: equal L3 domains with fewer than 6 physical cores each; whole machine used.
    SmallCacheDomains {
        /// Physical cores in the largest domain.
        physical: usize,
    },
    /// `auto`: fewer than 2 efficiency cores, so hybrid `auto` stays at `all` (no paced profile).
    FewEfficiencyCores,
    /// The platform has no thread affinity; only thread counts (and macOS QoS) apply.
    NoAffinity(Platform),
    /// `auto` on Linux leaves the main thread unrestricted (affinity is inherited).
    MainThreadUnrestricted,
    /// Topology detection failed; the uniform rule ran on `available_parallelism`.
    DetectionFailed(String),
}

impl Note {
    /// Whether the note is a warning (the request could not be honoured as asked).
    #[must_use]
    pub fn is_warning(&self) -> bool {
        matches!(
            self,
            Self::AllowedSetEmpty
                | Self::NoEfficiencyCores
                | Self::NoPerformanceCores
                | Self::CountClamped { .. }
                | Self::NoAffinity(_)
                | Self::DetectionFailed(_)
        )
    }
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AllowedSetEmpty => {
                f.write_str("process affinity shares no CPU with the topology; using every CPU")
            }
            Self::SingleCoreClass => f.write_str("one core class: performance is the same as all"),
            Self::NoEfficiencyCores => {
                f.write_str("no efficiency cores: efficiency falls back to all")
            }
            Self::NoPerformanceCores => {
                f.write_str("no allowed performance cores: performance falls back to all")
            }
            Self::CountClamped { requested, granted } => {
                write!(
                    f,
                    "count({requested}) clamped to the {granted} allowed logical CPUs"
                )
            }
            Self::SmallFastCluster { physical } => {
                write!(
                    f,
                    "fast cluster has {physical} physical cores (< 4): treated as uniform"
                )
            }
            Self::L3SizesUnknown => f.write_str("L3 domain sizes unknown: treated as uniform"),
            Self::SmallCacheDomains { physical } => {
                write!(
                    f,
                    "equal L3 domains of {physical} physical cores (< 6): whole machine"
                )
            }
            Self::FewEfficiencyCores => f.write_str(
                "fewer than 2 efficiency cores: auto stays unrestricted (no paced profile)",
            ),
            Self::NoAffinity(platform) => {
                write!(
                    f,
                    "no thread affinity on {platform:?}: pinning skipped, thread counts apply"
                )
            }
            Self::MainThreadUnrestricted => f.write_str(
                "main thread left unrestricted (Linux affinity is inherited by later threads)",
            ),
            Self::DetectionFailed(reason) => {
                write!(
                    f,
                    "topology detection failed ({reason}): uniform rule on available parallelism"
                )
            }
        }
    }
}

/// What hybrid `auto` needs to switch profiles at run time (see `docs/threading.md`,
/// Adaptive auto). The pools start in the throughput profile: unpinned, bevy sizes.
/// The paced profile restricts compute to `performance`, IO and async compute to
/// `efficiency`, the main thread to `paced_main_thread`, and parks compute workers
/// down to `paced_compute` active, then `floor_compute` when background stays saturated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdaptivePlan {
    /// Allowed performance cores (logical ids).
    pub performance: CoreSet,
    /// Allowed efficiency cores (logical ids).
    pub efficiency: CoreSet,
    /// Every allowed CPU: what "unrestricted" restores.
    pub allowed: CoreSet,
    /// Active compute workers in the paced profile (P logical CPUs - 1, or - 2 with a
    /// render thread, at least 1).
    pub paced_compute: usize,
    /// Fewest active compute workers parking may leave (P physical cores - 1, or - 2 with a
    /// render thread, at least 1).
    pub floor_compute: usize,
    /// Restriction of the main thread and the render thread in the paced profile (P set on
    /// Windows, free elsewhere).
    pub paced_main_thread: Pin,
}

impl fmt::Display for AdaptivePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "adaptive: starts throughput (unpinned); paced = compute on {}, io and async compute on {}, main thread {}, compute workers active {} then {} when background saturates",
            self.performance,
            self.efficiency,
            self.paced_main_thread,
            self.paced_compute,
            self.floor_compute
        )
    }
}

/// The resolved placement of the compute, async-compute and IO pools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadPlan {
    /// The mode that was asked for.
    pub requested: AffinityMode,
    /// The CPU shape found in the allowed set.
    pub architecture: Architecture,
    /// The compute pool; `None` leaves bevy's default (every logical CPU, unpinned).
    pub compute: Option<PoolPlan>,
    /// The async-compute pool; `None` leaves bevy's default.
    pub async_compute: Option<PoolPlan>,
    /// The IO pool; `None` leaves bevy's default.
    pub io: Option<PoolPlan>,
    /// Restriction for the thread doing runtime start-up.
    pub main_thread: Pin,
    /// Restriction for the host's render thread, which follows the main thread's rule;
    /// `None` unless [`Self::with_render_thread`] made room for one.
    pub render_thread: Option<Pin>,
    /// Seed of the random core choice (`count(n)` only).
    pub seed: Option<u64>,
    /// Fallbacks and adjustments, in the order they were made.
    pub notes: Vec<Note>,
    /// The platform the plan is for.
    pub platform: Platform,
    /// Run-time profile switching (hybrid `auto` only); `None`: the plan is static.
    pub adaptive: Option<AdaptivePlan>,
}

impl ThreadPlan {
    pub(crate) fn new(
        requested: AffinityMode,
        architecture: Architecture,
        platform: Platform,
    ) -> Self {
        Self {
            requested,
            architecture,
            compute: None,
            async_compute: None,
            io: None,
            main_thread: Pin::Free,
            render_thread: None,
            seed: None,
            notes: Vec::new(),
            platform,
            adaptive: None,
        }
    }

    /// The plan when topology detection failed: every pool at bevy's default
    /// (sized from `available_parallelism`), nothing pinned, as for `all`.
    #[must_use]
    pub fn detection_failed(requested: AffinityMode, platform: Platform, reason: String) -> Self {
        let mut plan = Self::new(requested, Architecture::Uniform, platform);
        plan.notes.push(Note::DetectionFailed(reason));
        plan
    }

    /// The plan for a host that renders on a second frame thread: that thread runs on the
    /// compute set, so the compute workers of the confined `auto` plans (static L3 sets, and
    /// the paced profiles of hybrid `auto`) drop by one, and never below one. Pools at bevy's
    /// default size and the counts of explicit modes stay as they are.
    #[must_use]
    pub fn with_render_thread(mut self) -> Self {
        if self.render_thread.is_some() {
            return self;
        }
        if self.requested == AffinityMode::Auto {
            let one_less = |workers: usize| workers.saturating_sub(1).max(1);
            if let Some(adaptive) = &mut self.adaptive {
                adaptive.paced_compute = one_less(adaptive.paced_compute);
                adaptive.floor_compute = one_less(adaptive.floor_compute);
            } else if let Some(compute) = &mut self.compute {
                compute.pins.truncate(one_less(compute.pins.len()));
            }
        }
        self.render_thread = Some(self.main_thread.clone());
        self
    }

    /// Compute pool thread count (`None`: bevy's default).
    #[must_use]
    pub fn compute_threads(&self) -> Option<usize> {
        self.compute.as_ref().map(PoolPlan::threads)
    }
}

impl fmt::Display for ThreadPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pool = |plan: &Option<PoolPlan>| {
            plan.as_ref()
                .map_or_else(|| "bevy default".to_owned(), ToString::to_string)
        };
        write!(
            f,
            "thread plan: mode {} on {:?} ({}); compute {}; async compute {}; io {}; main thread {}",
            self.requested,
            self.platform,
            self.architecture,
            pool(&self.compute),
            pool(&self.async_compute),
            pool(&self.io),
            self.main_thread
        )?;
        if let Some(render) = &self.render_thread {
            write!(f, "; render thread {render}")?;
        }
        if let Some(seed) = self.seed {
            write!(f, "; seed {seed}")?;
        }
        if let Some(adaptive) = &self.adaptive {
            write!(f, "; {adaptive}")?;
        }
        Ok(())
    }
}

/// bevy's default IO and async-compute sizing: a quarter of the logical CPUs, 1 to 4.
#[must_use]
pub fn default_aux_threads(logical: usize) -> usize {
    ((logical as f64 * 0.25).round() as usize).clamp(1, 4)
}

/// Resolve `mode` on `topology`, restricted to the process's `allowed` CPUs.
/// `seed` drives the random core choice of `count(n)`.
#[must_use]
pub fn resolve(
    mode: AffinityMode,
    topology: &Topology,
    allowed: &CoreSet,
    seed: u64,
) -> ThreadPlan {
    let platform = topology.platform();
    let mut notes = Vec::new();
    let mut allowed = CoreSet::new(topology.within(allowed).map(|cpu| cpu.id));
    if allowed.is_empty() {
        notes.push(Note::AllowedSetEmpty);
        allowed = topology.all();
    }
    let mut plan = match mode {
        AffinityMode::Auto => auto::resolve(topology, &allowed),
        _ => {
            let architecture = auto::classify(topology, &allowed, &mut Vec::new());
            let mut plan = ThreadPlan::new(mode, architecture, platform);
            explicit::resolve(&mut plan, topology, &allowed, seed);
            plan
        }
    };
    notes.append(&mut plan.notes);
    if !platform.has_affinity() {
        notes.push(Note::NoAffinity(platform));
    }
    plan.notes = notes;
    plan
}
