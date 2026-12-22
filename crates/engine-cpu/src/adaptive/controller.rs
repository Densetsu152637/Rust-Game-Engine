//! The adaptive controller: samples the registered threads, feeds the [`Rule`] and
//! applies its profile (thread restrictions, parking, ideal-CPU hints).

use super::{
    AdaptiveConfig, AdaptiveStatus, Profile,
    rule::{Rule, Sample},
};
use crate::{
    parking::ParkLot,
    plan::{AdaptivePlan, Pin},
    registry::{NO_HINT, PoolKind, Registered, Registry},
    topology::CoreSet,
};
use bevy_tasks::TaskPool;
use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
    thread::ThreadId,
    time::{Duration, Instant},
};

/// Longest a parking admission window may hold up `frame_tick` (once per sample).
const ADMISSION_WINDOW: Duration = Duration::from_millis(3);

/// Adaptive `auto`'s controller for one set of pools.
pub(crate) struct Controller {
    plan: AdaptivePlan,
    config: AdaptiveConfig,
    registry: &'static Registry,
    compute: &'static TaskPool,
    parking: ParkLot,
    rule: Rule,
    /// The profile last applied to the threads.
    applied: Profile,
    started: Instant,
    last_sample: Instant,
    last_frame: Option<Instant>,
    frames_ms: Vec<f64>,
    /// Last CPU time read per background thread.
    cpu: HashMap<ThreadId, Duration>,
    background: f64,
    suspended: bool,
}

/// Mean of the slowest 1% of `frames` (at least one frame), ms; sorts in place.
fn slowest_percent(frames: &mut [f64]) -> Option<f64> {
    if frames.is_empty() {
        return None;
    }
    frames.sort_by(|a, b| b.total_cmp(a));
    let count = (frames.len() / 100).max(1);
    Some(frames[..count].iter().sum::<f64>() / count as f64)
}

impl Controller {
    pub(crate) fn new(
        plan: AdaptivePlan,
        config: AdaptiveConfig,
        registry: &'static Registry,
        compute: &'static TaskPool,
    ) -> Self {
        let parking = ParkLot::new(Arc::new(move || registry.is_current(PoolKind::Compute)));
        if config.ideal_cpu && !cfg!(windows) {
            tracing::info!(
                "thread affinity: ideal-CPU hints requested but this OS has no such hint; skipped"
            );
        }
        tracing::info!(
            "thread affinity: adaptive auto starts in throughput (parking {}, ideal cpu {})",
            if config.parking { "on" } else { "off" },
            if config.ideal_cpu { "on" } else { "off" }
        );
        let now = Instant::now();
        Self {
            plan,
            rule: Rule::new(config),
            config,
            registry,
            compute,
            parking,
            applied: Profile::Throughput,
            started: now,
            last_sample: now,
            last_frame: None,
            frames_ms: Vec::new(),
            cpu: HashMap::new(),
            background: 0.0,
            suspended: false,
        }
    }

    /// Record one frame boundary at `now`; samples once per sample period.
    pub(crate) fn on_frame(&mut self, now: Instant) {
        if self.suspended {
            return;
        }
        if let Some(last) = self.last_frame.replace(now) {
            self.frames_ms
                .push(now.saturating_duration_since(last).as_secs_f64() * 1000.0);
        }
        if now.saturating_duration_since(self.last_sample) >= self.config.sample_period {
            self.sample(now);
        }
    }

    fn sample(&mut self, now: Instant) {
        let wall = now.saturating_duration_since(self.last_sample);
        self.last_sample = now;
        let threads = self.registry.snapshot();
        self.background = self.background_utilization(&threads, wall);
        let sample = Sample {
            at: now.saturating_duration_since(self.started),
            background: self.background,
            frame_low_ms: slowest_percent(&mut self.frames_ms),
        };
        self.frames_ms.clear();
        if let Some((profile, reason)) = self.rule.observe(&sample) {
            tracing::info!(
                "thread affinity: adaptive auto {} -> {profile} ({reason}: background {:.2}, frame 1% low {} ms); switch {}",
                self.applied,
                sample.background,
                sample
                    .frame_low_ms
                    .map_or_else(|| "-".to_owned(), |low| format!("{low:.2}")),
                self.rule.switches()
            );
            self.apply(profile, &threads);
        }
        self.maintain(&threads);
    }

    /// Background CPU time over `wall`, as a share of what the background threads
    /// could have used; threads seen for the first time only set their baseline.
    fn background_utilization(&mut self, threads: &[Arc<Registered>], wall: Duration) -> f64 {
        let (mut used, mut capacity) = (Duration::ZERO, Duration::ZERO);
        for thread in threads.iter().filter(|thread| thread.kind.is_background()) {
            let Some(time) = thread.os.as_ref().and_then(|os| os.cpu_time().ok()) else {
                continue;
            };
            if let Some(previous) = self.cpu.insert(thread.id, time) {
                used += time.saturating_sub(previous);
                capacity += wall;
            }
        }
        if capacity.is_zero() {
            0.0
        } else {
            (used.as_secs_f64() / capacity.as_secs_f64()).min(1.0)
        }
    }

    /// Restrict every registered thread as `profile` says and reset its hint.
    pub(crate) fn apply(&mut self, profile: Profile, threads: &[Arc<Registered>]) {
        let failures = threads
            .iter()
            .filter(|thread| !self.restrict(profile, thread))
            .count();
        if failures > 0 {
            tracing::warn!(
                "thread affinity: {failures} threads not restricted for the {profile} profile"
            );
        }
        self.applied = profile;
    }

    /// Restrict one thread as `profile` says and reset its hint; `false` when the OS refused.
    fn restrict(&self, profile: Profile, thread: &Registered) -> bool {
        let paced = profile != Profile::Throughput;
        let frame_thread = match &self.plan.paced_main_thread {
            Pin::Set(set) => Some(set),
            Pin::Free | Pin::Core(_) => None,
        };
        let target: Option<&CoreSet> = match thread.kind {
            PoolKind::Compute => paced.then_some(&self.plan.performance),
            PoolKind::AsyncCompute | PoolKind::Io => paced.then_some(&self.plan.efficiency),
            PoolKind::Main | PoolKind::Render if frame_thread.is_some() => {
                frame_thread.filter(|_| paced)
            }
            PoolKind::Main | PoolKind::Render => return true,
        };
        thread.hint.store(NO_HINT, Ordering::Relaxed);
        let Some(os) = &thread.os else {
            return true;
        };
        if let Err(error) = os.restrict(target, &self.plan.allowed) {
            tracing::debug!("{:?} thread not restricted: {error}", thread.kind);
            return false;
        }
        true
    }

    /// Put the render thread, which registers after start-up, where the applied profile
    /// wants it; later switches reach it like every other thread.
    pub(crate) fn place_render_thread(&self) {
        for thread in &self.registry.snapshot() {
            if thread.kind == PoolKind::Render && !self.restrict(self.applied, thread) {
                tracing::warn!("thread affinity: render thread not restricted");
            }
        }
    }

    /// Run one parking admission window for the applied profile (called from
    /// `frame_tick`, between frames, so no system can take a park task) and refresh
    /// ideal-CPU hints.
    pub(crate) fn maintain(&mut self, threads: &[Arc<Registered>]) {
        let workers = self.compute.thread_num();
        let active = match self.applied {
            Profile::Throughput => workers,
            Profile::Paced => self.plan.paced_compute,
            Profile::PacedDeep => self.plan.floor_compute,
        };
        let target = if self.config.parking {
            // Never park the last worker, whatever the plan says.
            workers.saturating_sub(active.max(1))
        } else {
            0
        };
        if target > 0 || !self.parking.parked().is_empty() {
            self.parking.admit(self.compute, target, ADMISSION_WINDOW);
        }
        if self.config.ideal_cpu {
            self.hint(threads);
        }
    }

    /// Round-robin ideal CPUs: active compute workers over the compute set,
    /// background workers over the background set (throughput: every allowed CPU,
    /// background from the highest id down). Parked workers are skipped.
    fn hint(&self, threads: &[Arc<Registered>]) {
        let parked = self.parking.parked();
        let (compute, background): (Vec<usize>, Vec<usize>) = match self.applied {
            Profile::Throughput => (
                self.plan.allowed.ids().to_vec(),
                self.plan.allowed.ids().iter().rev().copied().collect(),
            ),
            Profile::Paced | Profile::PacedDeep => (
                self.plan.performance.ids().to_vec(),
                self.plan.efficiency.ids().to_vec(),
            ),
        };
        let (mut next_compute, mut next_background) = (0, 0);
        for thread in threads {
            let (set, next) = match thread.kind {
                PoolKind::Compute if !parked.contains(&thread.id) => (&compute, &mut next_compute),
                PoolKind::AsyncCompute | PoolKind::Io => (&background, &mut next_background),
                PoolKind::Compute | PoolKind::Main | PoolKind::Render => continue,
            };
            if set.is_empty() {
                continue;
            }
            let cpu = set[*next % set.len()];
            *next += 1;
            if thread.hint.load(Ordering::Relaxed) == cpu {
                continue;
            }
            let Some(os) = &thread.os else {
                continue;
            };
            match os.hint_cpu(cpu) {
                Ok(_) => thread.hint.store(cpu, Ordering::Relaxed),
                Err(error) => tracing::debug!("{:?} thread not hinted: {error}", thread.kind),
            }
        }
    }

    pub(crate) fn status(&self) -> AdaptiveStatus {
        AdaptiveStatus {
            profile: self.applied,
            switches: self.rule.switches(),
            parked: self.parking.parked().len(),
            background: self.background,
            parking: self.config.parking,
            ideal_cpu: self.config.ideal_cpu,
            suspended: self.suspended,
        }
    }

    /// Throughput, nothing parked, no adapting until [`Controller::resume`].
    pub(crate) fn suspend(&mut self) {
        if self.suspended {
            return;
        }
        let threads = self.registry.snapshot();
        self.apply(Profile::Throughput, &threads);
        self.parking.release_all();
        self.suspended = true;
    }

    /// Adapt again from a fresh throughput state.
    pub(crate) fn resume(&mut self) {
        if !self.suspended {
            return;
        }
        let now = Instant::now();
        self.rule.restart();
        self.suspended = false;
        self.started = now;
        self.last_sample = now;
        self.last_frame = None;
        self.frames_ms.clear();
        self.cpu.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_tasks::TaskPoolBuilder;

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn slowest_percent_is_the_mean_of_the_worst_frames() {
        assert_eq!(slowest_percent(&mut []), None);
        assert_eq!(slowest_percent(&mut [1.0, 9.0, 2.0]), Some(9.0));
        let mut frames: Vec<f64> = (1..=200).map(f64::from).collect();
        assert_eq!(slowest_percent(&mut frames), Some(199.5));
    }

    /// A controller over a private 4-worker compute pool (paced 2, floor 1).
    fn controller(parking: bool) -> Controller {
        let registry: &'static Registry = Box::leak(Box::new(Registry::new()));
        let pool: &'static TaskPool = Box::leak(Box::new(
            TaskPoolBuilder::new()
                .num_threads(4)
                .on_thread_spawn(move || registry.register_current(PoolKind::Compute))
                .build(),
        ));
        wait_for("4 registered", || registry.snapshot().len() == 4);
        let host = CoreSet::new(0..std::thread::available_parallelism().map_or(1, usize::from));
        let plan = AdaptivePlan {
            performance: host.clone(),
            efficiency: host.clone(),
            allowed: host,
            paced_compute: 2,
            floor_compute: 1,
            paced_main_thread: Pin::Free,
        };
        let config = AdaptiveConfig {
            parking,
            ..AdaptiveConfig::default()
        };
        Controller::new(plan, config, registry, pool)
    }

    /// Apply `profile`, then run samples' admission windows until `parked`
    /// workers are parked.
    fn switch(controller: &mut Controller, profile: Profile, parked: usize) {
        let threads = controller.registry.snapshot();
        controller.apply(profile, &threads);
        wait_for("the parking target", || {
            controller.maintain(&threads);
            controller.status().parked == parked
        });
    }

    #[test]
    fn profiles_park_down_to_paced_then_floor_and_throughput_releases_all() {
        let mut controller = controller(true);
        switch(&mut controller, Profile::Paced, 2);
        switch(&mut controller, Profile::PacedDeep, 3);
        assert_eq!(controller.status().profile, Profile::PacedDeep);
        switch(&mut controller, Profile::Throughput, 0);
        switch(&mut controller, Profile::PacedDeep, 3);
        controller.suspend();
        wait_for("released on suspend", || controller.status().parked == 0);
        assert!(controller.status().suspended);
        assert_eq!(controller.status().profile, Profile::Throughput);
        controller.resume();
        assert!(!controller.status().suspended);
    }

    #[test]
    fn parking_off_never_parks() {
        let mut controller = controller(false);
        switch(&mut controller, Profile::PacedDeep, 0);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(controller.status().parked, 0);
        assert_eq!(controller.parking.target(), 0);
    }
}
