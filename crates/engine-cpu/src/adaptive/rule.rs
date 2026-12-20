//! The profile state machine of adaptive `auto`: pure, driven by one [`Sample`] a
//! second, so it is tested with synthetic samples and no timing.

use super::{AdaptiveConfig, Profile};
use std::{collections::VecDeque, time::Duration};

/// Samples of frame 1% low kept to form the paced baseline.
const BASELINE_SAMPLES: usize = 5;

/// One controller sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Sample {
    /// Time since the controller started (monotonic).
    pub(crate) at: Duration,
    /// Background (IO plus async compute) CPU time over the window, as a share of
    /// what those threads could have used (threads x wall time), 0 to 1.
    pub(crate) background: f64,
    /// Mean of the slowest 1% of the window's frames, ms (`None`: no frames).
    pub(crate) frame_low_ms: Option<f64>,
}

/// Why the rule switched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// Background stayed at or above the on-threshold.
    BackgroundBusy,
    /// Background stayed below the off-threshold.
    BackgroundIdle,
    /// Background stayed saturated in the paced profile.
    BackgroundSaturated,
    /// Background fell below the saturation off-threshold.
    BackgroundUnsaturated,
    /// The deeper park made the frame 1% low worse than the paced baseline.
    FramesWorse,
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::BackgroundBusy => "background busy",
            Self::BackgroundIdle => "background idle",
            Self::BackgroundSaturated => "background saturated",
            Self::BackgroundUnsaturated => "background no longer saturated",
            Self::FramesWorse => "frame 1% low worse than paced",
        })
    }
}

/// The hysteresis state machine.
pub(crate) struct Rule {
    config: AdaptiveConfig,
    profile: Profile,
    entered: Duration,
    busy_since: Option<Duration>,
    idle_since: Option<Duration>,
    saturated_since: Option<Duration>,
    unsaturated_since: Option<Duration>,
    deep_blocked_until: Option<Duration>,
    /// Frame 1% lows of the latest paced samples.
    paced_lows: VecDeque<f64>,
    /// Paced baseline when the deeper park began.
    baseline: Option<f64>,
    deep_lows: Vec<f64>,
    switches: u64,
}

/// `since` while `condition` holds (set on its first sample), else `None`.
fn track(since: &mut Option<Duration>, condition: bool, at: Duration) -> Duration {
    if condition {
        at.saturating_sub(*since.get_or_insert(at))
    } else {
        *since = None;
        Duration::ZERO
    }
}

fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, count) = values.fold((0.0, 0_u32), |(sum, count), v| (sum + v, count + 1));
    (count > 0).then(|| sum / f64::from(count))
}

impl Rule {
    pub(crate) fn new(config: AdaptiveConfig) -> Self {
        Self {
            config,
            profile: Profile::Throughput,
            entered: Duration::ZERO,
            busy_since: None,
            idle_since: None,
            saturated_since: None,
            unsaturated_since: None,
            deep_blocked_until: None,
            paced_lows: VecDeque::new(),
            baseline: None,
            deep_lows: Vec::new(),
            switches: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn profile(&self) -> Profile {
        self.profile
    }

    pub(crate) fn switches(&self) -> u64 {
        self.switches
    }

    /// Back to a fresh throughput state at time zero, keeping the switch count
    /// (after a suspension).
    pub(crate) fn restart(&mut self) {
        let switches = self.switches;
        *self = Self::new(self.config);
        self.switches = switches;
    }

    /// Feed one sample; returns the new profile and why when the rule switches.
    pub(crate) fn observe(&mut self, sample: &Sample) -> Option<(Profile, Reason)> {
        let config = &self.config;
        let at = sample.at;
        // A sample's condition covers the window that ended at it, so a condition
        // first seen now has held for about one period already.
        let busy = track(
            &mut self.busy_since,
            sample.background >= config.on_threshold,
            at,
        );
        let idle = track(
            &mut self.idle_since,
            sample.background < config.off_threshold,
            at,
        );
        let saturated = track(
            &mut self.saturated_since,
            sample.background >= config.deep_threshold,
            at,
        );
        let unsaturated = track(
            &mut self.unsaturated_since,
            sample.background < config.deep_off_threshold,
            at,
        );
        let period = config.sample_period;
        let held = |span: Duration, hold: Duration| span + period >= hold;
        let dwelt = at.saturating_sub(self.entered) >= config.min_dwell;
        let decision = match self.profile {
            Profile::Throughput => (dwelt && held(busy, config.on_hold))
                .then_some((Profile::Paced, Reason::BackgroundBusy)),
            Profile::Paced => {
                if let Some(low) = sample.frame_low_ms {
                    self.paced_lows.push_back(low);
                    if self.paced_lows.len() > BASELINE_SAMPLES {
                        self.paced_lows.pop_front();
                    }
                }
                let deep_allowed =
                    config.parking && self.deep_blocked_until.is_none_or(|until| at >= until);
                if dwelt && held(idle, config.off_hold) {
                    Some((Profile::Throughput, Reason::BackgroundIdle))
                } else if dwelt && deep_allowed && held(saturated, config.deep_hold) {
                    Some((Profile::PacedDeep, Reason::BackgroundSaturated))
                } else {
                    None
                }
            }
            Profile::PacedDeep => {
                if let Some(low) = sample.frame_low_ms {
                    self.deep_lows.push(low);
                }
                let worse = match (self.baseline, mean(self.deep_lows.iter().copied())) {
                    (Some(baseline), Some(deep)) => deep > baseline * (1.0 + config.deep_tolerance),
                    _ => false,
                };
                if dwelt && held(idle, config.off_hold) {
                    Some((Profile::Throughput, Reason::BackgroundIdle))
                } else if dwelt && worse {
                    self.deep_blocked_until = Some(at + config.deep_cooldown);
                    Some((Profile::Paced, Reason::FramesWorse))
                } else if dwelt && held(unsaturated, config.deep_off_hold) {
                    Some((Profile::Paced, Reason::BackgroundUnsaturated))
                } else {
                    None
                }
            }
        };
        if let Some((profile, _)) = decision {
            self.enter(profile, at);
        }
        decision
    }

    fn enter(&mut self, profile: Profile, at: Duration) {
        if profile == Profile::PacedDeep {
            self.baseline = mean(self.paced_lows.iter().copied());
            self.deep_lows.clear();
        }
        if profile != Profile::PacedDeep {
            self.paced_lows.clear();
        }
        self.profile = profile;
        self.entered = at;
        self.switches += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(parking: bool) -> AdaptiveConfig {
        AdaptiveConfig {
            parking,
            ..AdaptiveConfig::default()
        }
    }

    /// Feed one sample per second from `from` for `seconds`, all with `background`
    /// and `low`; returns every switch with the second it happened.
    fn run(
        rule: &mut Rule,
        from: u64,
        seconds: u64,
        background: f64,
        low: f64,
    ) -> Vec<(u64, Profile, Reason)> {
        (from..from + seconds)
            .filter_map(|second| {
                rule.observe(&Sample {
                    at: Duration::from_secs(second),
                    background,
                    frame_low_ms: Some(low),
                })
                .map(|(profile, reason)| (second, profile, reason))
            })
            .collect()
    }

    #[test]
    fn idle_background_stays_in_throughput() {
        let mut rule = Rule::new(config(true));
        assert!(run(&mut rule, 1, 60, 0.02, 5.0).is_empty());
        assert_eq!(rule.profile(), Profile::Throughput);
        assert_eq!(rule.switches(), 0);
    }

    #[test]
    fn busy_background_switches_to_paced_after_the_dwell_and_hold() {
        let mut rule = Rule::new(config(false));
        // Busy from the start: the 5 s minimum dwell from start-up governs.
        let switches = run(&mut rule, 1, 10, 0.5, 6.0);
        assert_eq!(switches, vec![(5, Profile::Paced, Reason::BackgroundBusy)]);
    }

    #[test]
    fn a_short_burst_does_not_switch() {
        let mut rule = Rule::new(config(true));
        run(&mut rule, 1, 10, 0.0, 5.0);
        // One busy second (under the 2 s hold), then idle again.
        assert!(run(&mut rule, 11, 1, 0.9, 5.0).is_empty());
        assert!(run(&mut rule, 12, 10, 0.0, 5.0).is_empty());
    }

    #[test]
    fn busy_for_two_seconds_switches_and_idle_for_five_returns() {
        let mut rule = Rule::new(config(false));
        run(&mut rule, 1, 10, 0.0, 5.0);
        let on = run(&mut rule, 11, 3, 0.5, 6.0);
        assert_eq!(on, vec![(12, Profile::Paced, Reason::BackgroundBusy)]);
        // Idle right away: the 5 s off-hold (and dwell) apply.
        let off = run(&mut rule, 14, 8, 0.01, 5.0);
        assert_eq!(off, vec![(18, Profile::Throughput, Reason::BackgroundIdle)]);
        assert_eq!(rule.switches(), 2);
    }

    #[test]
    fn between_the_thresholds_holds_the_current_profile() {
        let mut rule = Rule::new(config(false));
        run(&mut rule, 1, 10, 0.5, 6.0);
        assert_eq!(rule.profile(), Profile::Paced);
        // 0.1 is under the on-threshold but above the off-threshold: stay paced.
        assert!(run(&mut rule, 11, 30, 0.1, 6.0).is_empty());
        assert_eq!(rule.profile(), Profile::Paced);
    }

    #[test]
    fn saturated_background_parks_deeper_only_with_parking_on() {
        let mut off = Rule::new(config(false));
        run(&mut off, 1, 30, 0.95, 6.0);
        assert_eq!(off.profile(), Profile::Paced);

        let mut on = Rule::new(config(true));
        let switches = run(&mut on, 1, 12, 0.95, 6.0);
        assert_eq!(
            switches,
            vec![
                (5, Profile::Paced, Reason::BackgroundBusy),
                (10, Profile::PacedDeep, Reason::BackgroundSaturated),
            ]
        );
    }

    #[test]
    fn deeper_park_backs_off_when_frames_get_worse_and_waits_out_the_cooldown() {
        let mut rule = Rule::new(config(true));
        run(&mut rule, 1, 9, 0.95, 6.0);
        assert_eq!(run(&mut rule, 10, 1, 0.95, 6.0).len(), 1);
        assert_eq!(rule.profile(), Profile::PacedDeep);
        // 1% low 7.9 ms against a 6.0 ms paced baseline: 32% worse (> 10%).
        let back = run(&mut rule, 11, 5, 0.95, 7.9);
        assert_eq!(back, vec![(15, Profile::Paced, Reason::FramesWorse)]);
        // Still saturated, but the deeper park is blocked for the 60 s cooldown.
        assert!(run(&mut rule, 16, 59, 0.95, 6.0).is_empty());
        let again = run(&mut rule, 75, 1, 0.95, 6.0);
        assert_eq!(
            again,
            vec![(75, Profile::PacedDeep, Reason::BackgroundSaturated)]
        );
    }

    #[test]
    fn deeper_park_stays_while_frames_hold_and_leaves_when_background_eases() {
        let mut rule = Rule::new(config(true));
        run(&mut rule, 1, 10, 0.95, 6.0);
        assert_eq!(rule.profile(), Profile::PacedDeep);
        // Within the 10% tolerance: stays.
        assert!(run(&mut rule, 11, 20, 0.95, 6.4).is_empty());
        // Busy but no longer saturated for 5 s: back to paced, not throughput.
        let eased = run(&mut rule, 31, 6, 0.3, 6.0);
        assert_eq!(
            eased,
            vec![(35, Profile::Paced, Reason::BackgroundUnsaturated)]
        );
        // Idle for 5 s: throughput, all parks released by the controller.
        let idle = run(&mut rule, 37, 6, 0.0, 5.0);
        assert_eq!(
            idle,
            vec![(41, Profile::Throughput, Reason::BackgroundIdle)]
        );
    }
}
