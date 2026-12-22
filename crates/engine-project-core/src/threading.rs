//! Thread affinity for the engine's task pools: the project default (manifest
//! `threading.affinity`), the player's override (settings key
//! [`PLAYER_SETTING_KEY`]) and the start-up call every host passes through
//! (`engine_project::Runtime::start`). Changes apply at the next start (restart).
//! Hybrid `auto` adapts at run time: every tick drives the controller
//! ([`frame_tick`]) and publishes its state as [`ThreadAffinityStatus`].
//! See `docs/threading.md`.

use crate::{Error, Result, persistence::PersistenceStore, schema::ThreadingManifest};
use bevy_ecs::prelude::{Resource, World};
pub use engine_cpu::{AdaptiveStatus, AffinityMode};
use engine_cpu::{CoreSet, StartupReport, ThreadPlan, Topology};
use serde_json::{Map, Value};

/// Player settings key (`settings/preferences`) that overrides the project's mode.
pub const PLAYER_SETTING_KEY: &str = "engine.threadAffinity";

/// The player's thread-affinity override in a settings map, if any.
///
/// # Errors
///
/// `settings.thread_affinity.invalid` when the value is not a mode.
pub fn player_affinity(settings: &Map<String, Value>) -> Result<Option<AffinityMode>> {
    settings
        .get(PLAYER_SETTING_KEY)
        .map(|value| {
            serde_json::from_value(value.clone()).map_err(|error| {
                Error::new(
                    "settings.thread_affinity.invalid",
                    format!("{PLAYER_SETTING_KEY}: {error}"),
                )
            })
        })
        .transpose()
}

/// The mode to apply: the player's override when present and valid, else the
/// project default. An invalid override is logged and ignored.
#[must_use]
pub fn effective_affinity(
    project: &ThreadingManifest,
    settings: Option<&Map<String, Value>>,
) -> AffinityMode {
    match settings.map(player_affinity).transpose() {
        Ok(player) => player.flatten().unwrap_or(project.affinity),
        Err(error) => {
            tracing::warn!("{error}; using the project thread affinity");
            project.affinity
        }
    }
}

/// The plan start-up would build on `topology` for this project and player
/// settings: the pure part of `engine_project::Runtime::start`'s pool set-up.
#[must_use]
pub fn plan_for(
    project: &ThreadingManifest,
    settings: Option<&Map<String, Value>>,
    topology: &Topology,
    allowed: &CoreSet,
    seed: u64,
) -> ThreadPlan {
    engine_cpu::resolve(
        effective_affinity(project, settings),
        topology,
        allowed,
        seed,
    )
}

/// Store the player's thread-affinity override; it applies at the next start.
///
/// # Errors
///
/// Fails when the settings cannot be read (other than missing) or written.
pub fn save_player_affinity(store: &PersistenceStore, mode: AffinityMode) -> Result<()> {
    let mut settings = read_settings(store)?.unwrap_or_default();
    settings.insert(
        PLAYER_SETTING_KEY.to_owned(),
        serde_json::to_value(mode).map_err(Error::from)?,
    );
    store.save_settings(settings, None)
}

fn read_settings(store: &PersistenceStore) -> Result<Option<Map<String, Value>>> {
    match store.load_settings(None) {
        Ok(settings) => Ok(Some(settings)),
        Err(error)
            if error
                .diagnostics
                .iter()
                .any(|d| d.code == "persistence.missing") =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Build the process-global task pools before the first tick, leaving a CPU of the
/// compute set to the host's `render_thread` if it will start one. Idempotent per
/// process; unreadable player settings are logged and the project mode applies.
#[doc(hidden)]
pub fn start_up(
    project: &ThreadingManifest,
    store: Option<&PersistenceStore>,
    render_thread: bool,
) -> StartupReport {
    let settings = store.and_then(|store| match read_settings(store) {
        Ok(settings) => settings,
        Err(error) => {
            tracing::warn!(
                "player settings unreadable ({error}); using the project thread affinity"
            );
            None
        }
    });
    let mode = effective_affinity(project, settings.as_ref());
    if render_thread {
        engine_cpu::start_up_with_render_thread(mode)
    } else {
        engine_cpu::start_up(mode)
    }
}

/// The adaptive thread-affinity controller's state (profile, switches, parked
/// workers), refreshed by every tick; absent unless hybrid `auto` is running.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct ThreadAffinityStatus(pub AdaptiveStatus);

/// Drive the adaptive controller for one frame and publish its state when it changed.
/// No system may be running on any thread, the host's render thread included.
#[doc(hidden)]
pub fn frame_tick(world: &mut World) {
    engine_cpu::frame_tick();
    if let Some(status) = engine_cpu::adaptive_status()
        && world.get_resource::<ThreadAffinityStatus>().map(|s| s.0) != Some(status)
    {
        world.insert_resource(ThreadAffinityStatus(status));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_cpu::{CoreClass, LogicalCpu, Platform};
    use serde_json::json;

    /// Intel 8P (SMT) + 16E, the shape the runner sees on a hybrid desktop.
    fn hybrid() -> Topology {
        let mut cpus = Vec::new();
        for id in 0..32 {
            let p = id < 16;
            cpus.push(LogicalCpu {
                id,
                core: if p { id / 2 } else { id - 8 },
                class: if p {
                    CoreClass::Performance
                } else {
                    CoreClass::Efficiency
                },
                smt_index: if p { (id % 2) as u8 } else { 0 },
                l3: Some(0),
            });
        }
        Topology::new(Platform::Windows, cpus, vec![36 << 20]).unwrap()
    }

    fn compute_threads(project: AffinityMode, settings: Option<Value>) -> Option<usize> {
        let topology = hybrid();
        let settings = settings.map(|value| value.as_object().unwrap().clone());
        plan_for(
            &ThreadingManifest {
                affinity: project,
                ..Default::default()
            },
            settings.as_ref(),
            &topology,
            &topology.all(),
            5,
        )
        .compute_threads()
    }

    #[test]
    fn start_up_thread_count_per_mode() {
        assert_eq!(compute_threads(AffinityMode::Auto, None), Some(32));
        assert_eq!(compute_threads(AffinityMode::All, None), None);
        assert_eq!(compute_threads(AffinityMode::Performance, None), Some(16));
        assert_eq!(compute_threads(AffinityMode::Efficiency, None), Some(16));
        assert_eq!(compute_threads(AffinityMode::Physical, None), Some(24));
        assert_eq!(
            compute_threads("count(40)".parse().unwrap(), None),
            Some(32)
        );
    }

    #[test]
    fn the_player_setting_overrides_the_project() {
        let player = json!({ PLAYER_SETTING_KEY: "physical", "volume": 0.5 });
        assert_eq!(compute_threads(AffinityMode::Auto, Some(player)), Some(24));
        let count = json!({ PLAYER_SETTING_KEY: { "count": 3 } });
        assert_eq!(compute_threads(AffinityMode::Auto, Some(count)), Some(3));
        let invalid = json!({ PLAYER_SETTING_KEY: { "count": 0 } });
        assert_eq!(
            compute_threads(AffinityMode::Physical, Some(invalid)),
            Some(24)
        );
        let unrelated = json!({ "volume": 0.5 });
        assert_eq!(
            compute_threads(AffinityMode::Performance, Some(unrelated)),
            Some(16)
        );
    }

    #[test]
    fn the_player_setting_round_trips_through_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = PersistenceStore::new(crate::persistence::PersistenceOptions::new(
            dir.path().to_path_buf(),
            "threading-test".into(),
        ))
        .unwrap();
        assert_eq!(read_settings(&store).unwrap(), None);
        store
            .save_settings(json!({"volume": 0.5}).as_object().unwrap().clone(), None)
            .unwrap();
        save_player_affinity(&store, AffinityMode::Efficiency).unwrap();
        let settings = read_settings(&store).unwrap().unwrap();
        assert_eq!(settings["volume"], 0.5);
        assert_eq!(
            player_affinity(&settings).unwrap(),
            Some(AffinityMode::Efficiency)
        );
    }
}
