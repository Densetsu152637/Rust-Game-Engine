//! Adaptive `auto` on hybrid CPUs: a controller that samples the registered pool
//! threads once a second and switches between the throughput and paced profiles
//! (see `docs/threading.md`, Adaptive auto). The frame loop drives it through
//! [`frame_tick`]; explicit modes never create it.

mod controller;
mod rule;

use crate::plan::AdaptivePlan;
use std::{
    fmt,
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

pub(crate) use controller::Controller;

/// Environment switch for worker parking (`0`, `off`, `false`: off; default on).
pub const PARKING_ENV: &str = "ENGINE_CPU_PARKING";
/// Environment switch for ideal-CPU hints (`1`, `on`, `true`: on; default off).
pub const IDEAL_CPU_ENV: &str = "ENGINE_CPU_IDEAL_CPU";

/// The run-time profile of adaptive `auto`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Profile {
    /// Every pool unpinned, nothing parked: what `all` does.
    Throughput,
    /// Compute on the P cores, IO and async compute on the E cores, compute
    /// workers parked down to P logical CPUs - 1.
    Paced,
    /// As paced, with compute workers parked down to P physical cores - 1 because
    /// background work stayed saturated.
    PacedDeep,
}

impl fmt::Display for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Throughput => "throughput",
            Self::Paced => "paced",
            Self::PacedDeep => "paced-deep",
        })
    }
}

/// Thresholds and switches of the adaptive controller. The defaults and their
/// basis are in `docs/threading.md` (Adaptive auto).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdaptiveConfig {
    /// How often the controller samples.
    pub sample_period: Duration,
    /// Background utilization at or above which paced is considered.
    pub on_threshold: f64,
    /// How long it must hold before throughput switches to paced.
    pub on_hold: Duration,
    /// Background utilization below which throughput is considered.
    pub off_threshold: f64,
    /// How long it must hold before paced switches back to throughput.
    pub off_hold: Duration,
    /// Shortest time in a profile before any switch.
    pub min_dwell: Duration,
    /// Background utilization at or above which the deeper park is considered.
    pub deep_threshold: f64,
    /// How long it must hold before paced parks deeper.
    pub deep_hold: Duration,
    /// Background utilization below which the deeper park is lifted.
    pub deep_off_threshold: f64,
    /// How long it must hold before the deeper park is lifted.
    pub deep_off_hold: Duration,
    /// Allowed worsening of the frame 1% low under the deeper park, as a fraction
    /// of the paced baseline, before it is undone.
    pub deep_tolerance: f64,
    /// How long the deeper park stays blocked after it made frames worse.
    pub deep_cooldown: Duration,
    /// Park compute workers in the paced profiles (env [`PARKING_ENV`]).
    pub parking: bool,
    /// Give each active worker an ideal CPU within its profile's set (Windows only;
    /// env [`IDEAL_CPU_ENV`]).
    pub ideal_cpu: bool,
}

impl Default for AdaptiveConfig {
    fn default() -> Self {
        Self {
            sample_period: Duration::from_secs(1),
            on_threshold: 0.15,
            on_hold: Duration::from_secs(2),
            off_threshold: 0.05,
            off_hold: Duration::from_secs(5),
            min_dwell: Duration::from_secs(5),
            deep_threshold: 0.70,
            deep_hold: Duration::from_secs(3),
            deep_off_threshold: 0.45,
            deep_off_hold: Duration::from_secs(5),
            deep_tolerance: 0.10,
            deep_cooldown: Duration::from_secs(60),
            parking: true,
            ideal_cpu: false,
        }
    }
}

impl AdaptiveConfig {
    /// The defaults with [`PARKING_ENV`] and [`IDEAL_CPU_ENV`] applied.
    #[must_use]
    pub fn from_env() -> Self {
        let flag = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|value| value.trim().to_ascii_lowercase())
        };
        let defaults = Self::default();
        Self {
            parking: flag(PARKING_ENV).map_or(defaults.parking, |v| {
                !matches!(v.as_str(), "0" | "off" | "false")
            }),
            ideal_cpu: flag(IDEAL_CPU_ENV).map_or(defaults.ideal_cpu, |v| {
                matches!(v.as_str(), "1" | "on" | "true")
            }),
            ..defaults
        }
    }
}

/// What the adaptive controller is doing now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdaptiveStatus {
    /// The profile in force.
    pub profile: Profile,
    /// Profile switches since start-up.
    pub switches: u64,
    /// Compute workers parked right now.
    pub parked: usize,
    /// Background utilization of the last sample (0 to 1).
    pub background: f64,
    /// Whether parking is enabled.
    pub parking: bool,
    /// Whether ideal-CPU hints are enabled.
    pub ideal_cpu: bool,
    /// Whether the controller is suspended (runtime stopped).
    pub suspended: bool,
}

impl fmt::Display for AdaptiveStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "adaptive auto: profile {}, {} switches, {} compute workers parked, background {:.2}, parking {}, ideal cpu {}{}",
            self.profile,
            self.switches,
            self.parked,
            self.background,
            if self.parking { "on" } else { "off" },
            if self.ideal_cpu { "on" } else { "off" },
            if self.suspended { ", suspended" } else { "" }
        )
    }
}

static CONTROLLER: OnceLock<Mutex<Controller>> = OnceLock::new();

fn with_controller<T>(f: impl FnOnce(&mut Controller) -> T) -> Option<T> {
    CONTROLLER
        .get()
        .map(|controller| f(&mut controller.lock().unwrap_or_else(PoisonError::into_inner)))
}

/// Create the process controller for `plan` on the global pools, or resume it.
pub(crate) fn start(plan: &AdaptivePlan, config: AdaptiveConfig) {
    let registry = crate::registry::Registry::global();
    registry.register_current(crate::registry::PoolKind::Main);
    if with_controller(Controller::resume).is_some() {
        return;
    }
    let Some(compute) = bevy_tasks::ComputeTaskPool::try_get() else {
        tracing::warn!("thread affinity: no compute task pool; adaptive auto disabled");
        return;
    };
    let controller = Controller::new(plan.clone(), config, registry, compute);
    if CONTROLLER.set(Mutex::new(controller)).is_err() {
        with_controller(Controller::resume);
    }
}

/// Place the registered render thread for the profile in force. A no-op unless adaptive
/// `auto` is running.
pub(crate) fn place_render_thread() {
    with_controller(|controller| controller.place_render_thread());
}

/// Call once per frame from the frame loop: records the frame time and, once per
/// sample period, samples the pool threads and applies any profile switch. A no-op
/// unless adaptive `auto` is running. No system may be running on any thread during the
/// call: a host with a render thread calls it while that thread is idle.
pub fn frame_tick() {
    let now = Instant::now();
    with_controller(|controller| controller.on_frame(now));
}

/// The adaptive controller's state; `None` unless adaptive `auto` is running.
#[must_use]
pub fn adaptive_status() -> Option<AdaptiveStatus> {
    with_controller(|controller| controller.status())
}

/// Return to the throughput profile, release every parked worker and stop
/// adapting until the next [`crate::start_up`] (call when the runtime stops).
pub fn suspend_adaptive() {
    with_controller(Controller::suspend);
}
