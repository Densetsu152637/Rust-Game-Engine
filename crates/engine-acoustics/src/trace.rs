use crate::{AcousticWorld, BandGains};

/// What a backend traces: the stochastic energy model of section 5.4.4.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnergyJob {
    /// Ray origin.
    pub emitter: [f32; 3],
    /// Receiver centre.
    pub receiver: [f32; 3],
    /// Receiver sphere radius, in metres.
    pub receiver_radius_m: f32,
    /// Number of rays.
    pub rays: u32,
    /// Most reflections of a ray.
    pub max_bounces: u16,
    /// Random seed.
    pub seed: u64,
}
/// Settings shared by the jobs of one trace call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TraceSettings {
    /// Histogram bin width, in seconds.
    pub bin_s: f32,
    /// Number of bins.
    pub bins: u32,
    /// Speed of sound, in m/s.
    pub speed_of_sound: f32,
    /// Air attenuation per band, in Np/m.
    pub air_np_per_m: BandGains,
}
/// Energy arriving at a receiver over time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EnergyHistogram {
    /// Bin width, in seconds.
    pub bin_s: f32,
    /// Energy per band in each time bin.
    pub bins: Vec<BandGains>,
    /// Rays traced.
    pub rays: u32,
    /// Energy that left the world, as a fraction of the emitted energy: each escaping ray
    /// adds its mean remaining band energy divided by the ray count.
    pub escaped: f32,
    /// Rays aborted by the tracer.
    pub aborted: u32,
    /// Mean distance between reflections, in metres.
    pub mean_free_path_m: f32,
}
/// Counters of one trace call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TraceStats {
    /// Rays traced.
    pub rays: u64,
    /// Ray segments traced.
    pub segments: u64,
    /// Time taken, in microseconds.
    pub elapsed_us: u32,
}
/// A propagation tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum BackendKind {
    /// The CPU tracer.
    Cpu,
    /// GPU compute shaders.
    GpuCompute,
    /// GPU hardware ray query.
    GpuRayQuery,
}
/// `Auto` (the default) tries hardware ray query when its self-test passes, then
/// GPU compute, then CPU. An explicit preference tries that tier and then the
/// lower tiers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BackendPreference {
    /// The best tier that works.
    #[default]
    Auto,
    /// The CPU tier only.
    Cpu,
    /// GPU compute, then CPU.
    GpuCompute,
    /// GPU ray query, then the lower tiers.
    GpuRayQuery,
}
/// Description of a backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendInfo {
    /// Tier.
    pub kind: BackendKind,
    /// Uses hardware ray query.
    pub hardware_rt: bool,
    /// GPU adapter name.
    pub adapter: Option<String>,
    /// GPU driver description.
    pub driver: Option<String>,
}
/// Failure of a backend, with a stable `acoustics.*` code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendError {
    /// Stable `acoustics.*` code.
    pub code: &'static str,
    /// Human-readable detail.
    pub message: String,
    /// The backend cannot be used again and the service demotes it.
    pub fatal: bool,
}
impl std::fmt::Display for BackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for BackendError {}

/// A tier that traces late-field jobs.
pub trait PropagationBackend: Send {
    /// Tier and adapter description.
    fn info(&self) -> BackendInfo;
    /// Capability probe plus self-test. `Err` means the tier is unavailable; the
    /// message becomes the fallback reason.
    ///
    /// # Errors
    /// A [`BackendError`] when the tier is unavailable.
    fn initialize(&mut self) -> Result<(), BackendError>;
    /// A changed revision means a full rebuild; dynamic transforms are an update.
    ///
    /// # Errors
    /// A [`BackendError`] when the backend cannot take the world.
    fn sync_world(&mut self, world: &AcousticWorld) -> Result<(), BackendError>;
    /// Runs on the propagation worker only. Fills `out[i]` for `jobs[i]`.
    ///
    /// # Errors
    /// A [`BackendError`] for an invalid job or setting, or a failed trace.
    fn trace(
        &mut self,
        world: &AcousticWorld,
        settings: &TraceSettings,
        jobs: &[EnergyJob],
        out: &mut Vec<EnergyHistogram>,
    ) -> Result<TraceStats, BackendError>;
}

/// CPU tier. `threads` is `1..=8`; results are bitwise identical for any thread
/// count (fixed ray chunks reduced in order).
#[derive(Clone, Copy, Debug)]
pub struct CpuBackend {
    threads: u8,
}
impl CpuBackend {
    /// A CPU tier using `threads` threads.
    ///
    /// # Errors
    /// `acoustics.request.invalid` unless `threads` is in `1..=8`.
    pub fn new(threads: u8) -> Result<Self, BackendError> {
        if (1..=8).contains(&threads) {
            Ok(Self { threads })
        } else {
            Err(BackendError {
                code: "acoustics.request.invalid",
                message: "CPU backend threads must be 1-8".into(),
                fatal: false,
            })
        }
    }
    /// Number of tracing threads.
    pub fn threads(&self) -> u8 {
        self.threads
    }
}
impl PropagationBackend for CpuBackend {
    fn info(&self) -> BackendInfo {
        BackendInfo {
            kind: BackendKind::Cpu,
            hardware_rt: false,
            adapter: None,
            driver: None,
        }
    }
    /// The CPU tier is always available.
    fn initialize(&mut self) -> Result<(), BackendError> {
        Ok(())
    }
    /// The CPU traverses the world it is handed, so there is nothing to upload.
    fn sync_world(&mut self, _world: &AcousticWorld) -> Result<(), BackendError> {
        Ok(())
    }
    fn trace(
        &mut self,
        world: &AcousticWorld,
        settings: &TraceSettings,
        jobs: &[EnergyJob],
        out: &mut Vec<EnergyHistogram>,
    ) -> Result<TraceStats, BackendError> {
        crate::trace_cpu::trace_jobs(world, settings, jobs, usize::from(self.threads), out)
    }
}

/// The direct path from a source to the listener.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirectPath {
    /// Unoccluded fraction of the source.
    pub visible_fraction: f32,
    /// Gain per band.
    pub gains: BandGains,
    /// Distance, in metres.
    pub distance_m: f32,
    /// Direction of arrival in the listener frame.
    pub direction: [f32; 3],
}
/// One early reflection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReflectionPath {
    /// Number of reflections on the path.
    pub order: u8,
    /// Travel time, in seconds.
    pub delay_s: f32,
    /// Path length, in metres.
    pub length_m: f32,
    /// Gain per band.
    pub gains: BandGains,
    /// Direction of arrival in the listener frame.
    pub direction: [f32; 3],
}
