//! The process-wide Steam session: owns the backend and is also the game-facing
//! handle, inserted into the game world as a resource.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use bevy_ecs::prelude::Resource;

use crate::backend::SteamBackend;
use crate::cloud::{CloudReport, CloudSync};
use crate::error::{SteamError, SteamResult};
use crate::net::{NetConnId, NetEvent, NetListenId};
use crate::stats::StatsService;
use crate::types::{StatValue, SteamEvent, SteamId, SteamStatus};

pub(crate) struct SessionState {
    pub(crate) backend: Box<dyn SteamBackend + Send>,
    pub(crate) started: bool,
    pub(crate) relaunching: bool,
    pub(crate) stats: StatsService,
    /// Events raised outside `run_callbacks`, delivered on the next tick.
    pub(crate) pending: Vec<SteamEvent>,
    pub(crate) cloud_report: Option<CloudReport>,
    pub(crate) net: NetRouter,
    pub(crate) input: crate::input::InputState,
}

/// What a networking endpoint owns, so one backend event queue can serve several endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NetKey {
    Listen(NetListenId),
    Conn(NetConnId),
    Auth(SteamId),
}

/// Splits the backend's single networking event queue between endpoints.
#[derive(Default)]
pub(crate) struct NetRouter {
    next_owner: u32,
    owners: BTreeMap<NetKey, u32>,
    inboxes: BTreeMap<u32, VecDeque<NetEvent>>,
}

impl NetRouter {
    fn route(&mut self, event: NetEvent) {
        let key = match &event {
            NetEvent::ConnectionRequest { listen, .. } => NetKey::Listen(*listen),
            NetEvent::Connected { conn, .. } | NetEvent::Closed { conn, .. } => NetKey::Conn(*conn),
            NetEvent::AuthResult { user, .. } => NetKey::Auth(*user),
        };
        let Some(&owner) = self.owners.get(&key) else {
            return; // Released or never claimed: nobody is waiting for it.
        };
        if let NetEvent::ConnectionRequest { conn, .. } = &event {
            self.owners.insert(NetKey::Conn(*conn), owner);
        }
        self.inboxes.entry(owner).or_default().push_back(event);
    }
}

/// The process-wide owner of the Steam backend. Clone it into every runner
/// generation: the first `before_graphics` performs the restart check and `init`,
/// later generations reuse the result without calling Steam again. The backend is
/// dropped (Steam shuts down) when the last clone is dropped.
///
/// The same type is inserted into the game world as a resource. Its methods are
/// safe to call whether or not Steam is present: with no Steam they return
/// `SteamError::Unavailable`. Call them from the tick thread only.
///
/// ```
/// use engine_steam::{NullBackend, SteamError, SteamSession, UnavailableReason};
///
/// let session = SteamSession::new(Box::new(NullBackend::not_compiled()));
/// assert_eq!(
///     session.unlock_achievement("FIRST_WIN"),
///     Err(SteamError::Unavailable(UnavailableReason::NotCompiled))
/// );
/// ```
#[must_use]
#[derive(Clone, Resource)]
pub struct SteamSession {
    inner: Arc<Mutex<SessionState>>,
}

impl SteamSession {
    /// Wraps a backend.
    pub fn new(backend: Box<dyn SteamBackend + Send>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(SessionState {
                backend,
                started: false,
                relaunching: false,
                stats: StatsService::default(),
                pending: Vec::new(),
                cloud_report: None,
                net: NetRouter::default(),
                input: Default::default(),
            })),
        }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, SessionState> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Runs `f` on the backend. The session lock is held only for the call, and `f` must
    /// not call back into the session.
    pub(crate) fn with_backend<R>(&self, f: impl FnOnce(&mut dyn SteamBackend) -> R) -> R {
        let mut state = self.lock();
        f(state.backend.as_mut())
    }

    /// Pumps Steam callbacks and returns their events. A host running `SteamPlugin` never
    /// calls this (the plugin pumps once per tick); tests and hosts without the plugin do.
    pub fn run_callbacks(&self) -> Vec<SteamEvent> {
        let mut state = self.lock();
        let mut events = std::mem::take(&mut state.pending);
        events.extend(state.backend.run_callbacks());
        events
    }

    pub(crate) fn net_register(&self) -> u32 {
        let mut state = self.lock();
        state.net.next_owner += 1;
        let owner = state.net.next_owner;
        state.net.inboxes.insert(owner, VecDeque::new());
        owner
    }

    pub(crate) fn net_claim(&self, owner: u32, key: NetKey) {
        self.lock().net.owners.insert(key, owner);
    }

    /// Number of routed ownership entries (listen sockets, connections, auth sessions);
    /// exposed so tests can prove refused connections do not leak router state.
    #[doc(hidden)]
    pub fn net_route_count(&self) -> usize {
        self.lock().net.owners.len()
    }

    pub(crate) fn net_release(&self, key: NetKey) {
        self.lock().net.owners.remove(&key);
    }

    pub(crate) fn net_unregister(&self, owner: u32) {
        let mut state = self.lock();
        state.net.owners.retain(|_, o| *o != owner);
        state.net.inboxes.remove(&owner);
    }

    /// Drains the backend's networking events into per-owner inboxes and returns `owner`'s.
    pub(crate) fn net_events(&self, owner: u32) -> Vec<NetEvent> {
        let mut state = self.lock();
        let events = state.backend.net_poll_events();
        for event in events {
            state.net.route(event);
        }
        state
            .net
            .inboxes
            .get_mut(&owner)
            .map(|inbox| inbox.drain(..).collect())
            .unwrap_or_default()
    }

    /// A non-owning handle, for callbacks stored inside the game world.
    pub(crate) fn downgrade(&self) -> WeakSession {
        WeakSession(Arc::downgrade(&self.inner))
    }

    /// Uploads a just-saved slot. Failures become `CloudSyncFailed` events; a
    /// disabled Cloud is the documented local-only mode and is silent.
    pub(crate) fn push_cloud(&self, cloud: &CloudSync, slot: &str) {
        let mut state = self.lock();
        match cloud.push_slot(state.backend.as_mut(), slot) {
            Ok(()) | Err(SteamError::CloudDisabled) => {}
            Err(error) => state.pending.push(SteamEvent::CloudSyncFailed {
                slot: slot.to_owned(),
                message: error.to_string(),
            }),
        }
    }

    /// The outcome of the startup Cloud sync, or `None` when Cloud sync is off for
    /// this project (`steam.cloud` false) or has not run.
    pub fn cloud_report(&self) -> Option<CloudReport> {
        self.lock().cloud_report.clone()
    }

    /// The backend current status.
    pub fn status(&self) -> SteamStatus {
        self.lock().backend.status()
    }

    /// Whether an achievement is unlocked.
    ///
    /// # Errors
    ///
    /// Those of [`crate::StatsService::is_unlocked`].
    pub fn is_achievement_unlocked(&self, name: &str) -> SteamResult<bool> {
        let mut state = self.lock();
        let SessionState { backend, stats, .. } = &mut *state;
        stats.is_unlocked(backend.as_mut(), name)
    }

    /// Unlocks an achievement; `Ok(true)` only for the call that unlocked it.
    ///
    /// # Errors
    ///
    /// Those of [`crate::StatsService::unlock`].
    pub fn unlock_achievement(&self, name: &str) -> SteamResult<bool> {
        let mut state = self.lock();
        let SessionState { backend, stats, .. } = &mut *state;
        stats.unlock(backend.as_mut(), name)
    }

    /// Reads a stat.
    ///
    /// # Errors
    ///
    /// Those of [`crate::StatsService::stat`].
    pub fn stat(&self, name: &str) -> SteamResult<StatValue> {
        let mut state = self.lock();
        let SessionState { backend, stats, .. } = &mut *state;
        stats.stat(backend.as_mut(), name)
    }

    /// Sets a stat. Changes are stored in batches (see `StatsService::tick`).
    ///
    /// # Errors
    ///
    /// Those of [`crate::StatsService::set_stat`].
    pub fn set_stat(&self, name: &str, value: StatValue) -> SteamResult<()> {
        let mut state = self.lock();
        let SessionState { backend, stats, .. } = &mut *state;
        stats.set_stat(backend.as_mut(), name, value)
    }

    /// Sets an integer progress stat clamped to `0..=max`; returns the stored value.
    ///
    /// # Errors
    ///
    /// Those of [`crate::StatsService::set_progress`].
    pub fn set_progress(&self, name: &str, value: i32, max: i32) -> SteamResult<i32> {
        let mut state = self.lock();
        let SessionState { backend, stats, .. } = &mut *state;
        stats.set_progress(backend.as_mut(), name, value, max)
    }

    /// Adds to an integer progress stat, clamped to `0..=max`; returns the new value.
    ///
    /// # Errors
    ///
    /// Those of [`crate::StatsService::add_progress`].
    pub fn add_progress(&self, name: &str, delta: i32, max: i32) -> SteamResult<i32> {
        let mut state = self.lock();
        let SessionState { backend, stats, .. } = &mut *state;
        stats.add_progress(backend.as_mut(), name, delta, max)
    }

    /// Stores pending stat changes immediately instead of waiting for the throttle.
    ///
    /// # Errors
    ///
    /// Those of [`crate::StatsService::flush`].
    pub fn store_stats_now(&self) -> SteamResult<bool> {
        let mut state = self.lock();
        let SessionState { backend, stats, .. } = &mut *state;
        stats.flush(backend.as_mut())
    }
}

/// A [`SteamSession`] that does not keep the backend alive.
#[derive(Clone)]
pub(crate) struct WeakSession(Weak<Mutex<SessionState>>);

impl WeakSession {
    pub(crate) fn upgrade(&self) -> Option<SteamSession> {
        self.0.upgrade().map(|inner| SteamSession { inner })
    }
}
