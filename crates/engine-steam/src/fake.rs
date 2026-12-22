//! Deterministic, scriptable in-memory backend for tests of later stages.
//!
//! It is compiled only with the `testing` feature. Tests script state with the
//! `with_*`/`push_event` methods and inspect the recorded call order through
//! [`FakeBackend::calls`].

use std::collections::{BTreeMap, BTreeSet};

use crate::backend::SteamBackend;
use crate::error::{SteamError, SteamResult};
use crate::fake_lobby::FakeLobbies;
use crate::fake_net::FakeNet;
use crate::fake_ugc::FakeUgc;
use crate::lobby::{LobbyBackend, LobbyRaw};
use crate::types::*;
use crate::workshop::{ItemUpdate, WorkshopItem};

mod backend;

/// In-memory Steam double.
///
/// ```
/// use engine_steam::{AppId, FakeBackend, SteamBackend};
///
/// let mut steam = FakeBackend::ready(AppId(480), "tester").with_restart_required(true);
/// assert_eq!(steam.restart_app_if_necessary(AppId(480)), Ok(true));
/// assert_eq!(steam.call_count("restart_app_if_necessary"), 1);
/// ```
#[derive(Debug, Clone)]
pub struct FakeBackend {
    status: SteamStatus,
    calls: Vec<String>,
    events: Vec<SteamEvent>,
    restart_required: bool,
    next_ticket: u32,
    rich_presence: BTreeMap<String, String>,
    achievements: BTreeMap<String, bool>,
    stats: BTreeMap<String, StatValue>,
    stored_stats: BTreeMap<String, StatValue>,
    stored_achievements: BTreeMap<String, bool>,
    stats_requested: bool,
    stats_delayed: bool,
    stats_ready: bool,
    cloud_enabled: bool,
    cloud_account_enabled: bool,
    cloud_quota: usize,
    cloud: BTreeMap<String, (Vec<u8>, i64)>,
    clock: i64,
    lobbies: BTreeMap<LobbyId, LobbyInfo>,
    next_lobby: u64,
    subscribed: BTreeSet<WorkshopItemId>,
    installed: BTreeMap<WorkshopItemId, InstalledItem>,
    controllers: Vec<ControllerId>,
    action_sets: BTreeMap<ControllerId, String>,
    ugc: FakeUgc,
    input_ready: bool,
    digital: BTreeMap<(ControllerId, String), bool>,
    analog: BTreeMap<(ControllerId, String), (f32, f32)>,
    set_defs: BTreeMap<String, BTreeSet<String>>,
    glyphs: BTreeMap<(String, String), Vec<ActionGlyph>>,
    canceled_tickets: BTreeSet<u32>,
    net: FakeNet,
    lobby_world: FakeLobbies,
}

impl FakeBackend {
    /// A ready backend for the given app and user.
    #[must_use]
    pub fn ready(app_id: AppId, user_name: &str) -> Self {
        Self::with_status(SteamStatus::Ready {
            app_id,
            user: SteamUser {
                id: SteamId(76_561_198_000_000_001),
                name: user_name.to_owned(),
            },
        })
    }

    /// A backend with an explicit status (use a non-ready one to script absence).
    #[must_use]
    pub fn with_status(status: SteamStatus) -> Self {
        Self {
            status,
            calls: Vec::new(),
            events: Vec::new(),
            restart_required: false,
            next_ticket: 1,
            rich_presence: BTreeMap::new(),
            achievements: BTreeMap::new(),
            stats: BTreeMap::new(),
            stored_stats: BTreeMap::new(),
            stored_achievements: BTreeMap::new(),
            stats_requested: false,
            stats_delayed: false,
            stats_ready: true,
            cloud_enabled: true,
            cloud_account_enabled: true,
            cloud_quota: usize::MAX,
            cloud: BTreeMap::new(),
            clock: 1_000,
            lobbies: BTreeMap::new(),
            next_lobby: 1,
            subscribed: BTreeSet::new(),
            installed: BTreeMap::new(),
            controllers: Vec::new(),
            action_sets: BTreeMap::new(),
            ugc: FakeUgc::default(),
            input_ready: false,
            digital: BTreeMap::new(),
            analog: BTreeMap::new(),
            set_defs: BTreeMap::new(),
            glyphs: BTreeMap::new(),
            canceled_tickets: BTreeSet::new(),
            net: FakeNet::default(),
            lobby_world: FakeLobbies::default(),
        }
    }

    /// Changes the status and queues a `StatusChanged` event.
    pub fn set_status(&mut self, status: SteamStatus) {
        self.events.push(SteamEvent::StatusChanged(status.clone()));
        self.status = status;
    }

    /// The relay network reports `Pending` for the first `polls` calls to `net_poll_events`.
    #[must_use]
    pub fn with_relay_delay(mut self, polls: u32) -> Self {
        self.net.set_relay_delay(polls);
        self
    }

    /// The relay network reports `Failed(message)`.
    #[must_use]
    pub fn with_relay_failure(mut self, message: &str) -> Self {
        self.net.set_relay_failure(Some(message.to_owned()));
        self
    }

    /// Caps the bytes a connection may hold unread before `net_send` reports `SendQueueFull`.
    #[must_use]
    pub fn with_net_queue_limit(mut self, bytes: usize) -> Self {
        self.net.set_queue_limit(bytes);
        self
    }

    /// Lowers the largest accepted message size.
    #[must_use]
    pub fn with_net_max_message(mut self, bytes: usize) -> Self {
        self.net.set_max_message(bytes);
        self
    }

    /// Makes `BeginAuthSession` verdicts negative.
    #[must_use]
    pub fn with_auth_rejection(mut self, reject: bool) -> Self {
        self.net.set_reject_auth(reject);
        self
    }

    /// Accepts the first `verdicts` `BeginAuthSession` verdicts, then rejects every later
    /// one (for scripting "the first login is fine, the second is refused").
    #[must_use]
    pub fn with_auth_rejection_after(mut self, verdicts: usize) -> Self {
        self.net.set_accept_budget(Some(verdicts));
        self
    }

    /// While enabled, unreliable messages are queued ahead of earlier ones (reversed
    /// order), so receivers can be tested against stale data.
    pub fn set_net_reorder(&mut self, enabled: bool) {
        self.net.set_reorder(enabled);
    }

    /// Queues a revocation verdict for an auth session, as Steam does when a user
    /// goes offline.
    pub fn revoke_net_auth(&mut self, user: SteamId) {
        self.net.revoke_auth(user);
    }

    /// Number of networking connections currently open in the model.
    pub fn net_open_connections(&self) -> usize {
        self.net.open_connections()
    }

    /// Number of active `BeginAuthSession` sessions.
    pub fn net_auth_sessions(&self) -> usize {
        self.net.active_auth_sessions()
    }

    /// A lobby owned by a remote player, joinable and listable.
    pub fn sim_add_lobby(
        &mut self,
        owner: SteamId,
        max_members: u32,
        data: &[(&str, &str)],
    ) -> LobbyId {
        let data = data
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        self.lobby_world.sim_add(owner, max_members, data)
    }

    /// A remote player joins a lobby (a change callback reaches the local user).
    pub fn sim_lobby_join(&mut self, lobby: LobbyId, user: SteamId) {
        self.lobby_world.sim_join(lobby, user);
    }

    /// A remote player leaves; ownership migrates to the first remaining member.
    pub fn sim_lobby_leave(&mut self, lobby: LobbyId, user: SteamId) {
        self.lobby_world.sim_leave(lobby, user);
    }

    /// A member becomes the owner (a change callback reaches the local user).
    pub fn sim_lobby_set_owner(&mut self, lobby: LobbyId, user: SteamId) {
        self.lobby_world.sim_set_owner(lobby, user);
    }

    /// Sets lobby metadata (a change callback reaches the local user).
    pub fn sim_lobby_set_data(&mut self, lobby: LobbyId, key: &str, value: &str) {
        self.lobby_world.sim_set_data(lobby, key, value);
    }

    /// The lobby disappears (all members gone).
    pub fn sim_lobby_destroy(&mut self, lobby: LobbyId) {
        self.lobby_world.sim_destroy(lobby);
    }

    /// The next `reads` snapshot reads of any lobby come back empty, as a transient
    /// Steam hiccup would.
    pub fn glitch_lobby_info(&mut self, reads: u32) {
        self.lobby_world.glitch_info(reads);
    }

    /// The next `lobby_create` fails with this reason.
    pub fn fail_next_lobby_create(&mut self, reason: &str) {
        self.lobby_world.fail_next_create(reason);
    }

    /// While held, lobby callbacks accumulate instead of being delivered.
    pub fn hold_lobby_callbacks(&mut self, hold: bool) {
        self.lobby_world.set_hold(hold);
    }

    /// Delivers held lobby callbacks, optionally in reverse order.
    pub fn release_lobby_callbacks(&mut self, reversed: bool) {
        self.lobby_world.release(reversed);
    }

    /// Repeats every pending lobby callback once.
    pub fn duplicate_lobby_callbacks(&mut self) {
        self.lobby_world.duplicate_pending();
    }

    /// Makes `restart_app_if_necessary` return `true`.
    #[must_use]
    pub fn with_restart_required(mut self, required: bool) -> Self {
        self.restart_required = required;
        self
    }

    /// Stats stay `StatsNotReady` after the request until [`FakeBackend::deliver_stats`].
    #[must_use]
    pub fn with_delayed_stats(mut self) -> Self {
        self.stats_delayed = true;
        self.stats_ready = false;
        self
    }

    /// Delivers the user stats, as Steam does some time after the request.
    pub fn deliver_stats(&mut self) {
        self.stats_ready = true;
        self.events.push(SteamEvent::StatsReceived);
    }

    /// Declares an achievement (locked).
    #[must_use]
    pub fn with_achievement(mut self, name: &str) -> Self {
        self.achievements.insert(name.to_owned(), false);
        self
    }

    /// Declares a stat with an initial value.
    #[must_use]
    pub fn with_stat(mut self, name: &str, value: StatValue) -> Self {
        self.stats.insert(name.to_owned(), value);
        self
    }

    /// Enables or disables Steam Cloud.
    #[must_use]
    pub fn with_cloud_enabled(mut self, enabled: bool) -> Self {
        self.cloud_enabled = enabled;
        self
    }

    /// Enables or disables Steam Cloud for the account.
    #[must_use]
    pub fn with_cloud_account_enabled(mut self, enabled: bool) -> Self {
        self.cloud_account_enabled = enabled;
        self
    }

    /// Caps total cloud bytes.
    #[must_use]
    pub fn with_cloud_quota(mut self, bytes: usize) -> Self {
        self.cloud_quota = bytes;
        self
    }

    /// Puts a file straight into the cloud store.
    #[must_use]
    pub fn with_cloud_file(mut self, name: &str, data: &[u8]) -> Self {
        self.clock += 1;
        let stamp = self.clock;
        self.cloud.insert(name.to_owned(), (data.to_vec(), stamp));
        self
    }

    /// Puts a file into the cloud store with an explicit Unix timestamp.
    #[must_use]
    pub fn with_cloud_file_at(mut self, name: &str, data: &[u8], timestamp: i64) -> Self {
        self.cloud
            .insert(name.to_owned(), (data.to_vec(), timestamp));
        self
    }

    /// Contents of a cloud file.
    pub fn cloud_file(&self, name: &str) -> Option<&[u8]> {
        self.cloud.get(name).map(|(data, _)| data.as_slice())
    }

    /// Registers an installed Workshop item.
    #[must_use]
    pub fn with_installed_item(mut self, item: InstalledItem) -> Self {
        self.installed.insert(item.id, item);
        self
    }

    /// Plugs in a controller.
    #[must_use]
    pub fn with_controller(mut self, controller: ControllerId) -> Self {
        self.controllers.push(controller);
        self
    }

    /// Adds an item to the fake Workshop catalog (what queries can find).
    #[must_use]
    pub fn with_workshop_item(mut self, item: WorkshopItem) -> Self {
        self.ugc.catalog.insert(item.id, item);
        self
    }

    /// Polls a download needs before it completes (default 2).
    #[must_use]
    pub fn with_download_polls(mut self, polls: u32) -> Self {
        self.ugc.download_polls = polls.max(1);
        self
    }

    /// Changes where an installed item lives (an existing `with_installed_item` entry).
    pub fn set_installed_path(&mut self, id: WorkshopItemId, path: std::path::PathBuf) {
        if let Some(item) = self.installed.get_mut(&id) {
            item.path = path;
        }
    }

    /// Switches the silent-download behaviour while running.
    pub fn set_silent_downloads(&mut self, silent: bool) {
        self.ugc.silent_downloads = silent;
    }

    /// Finished downloads send no completion reply, only the changed item state.
    #[must_use]
    pub fn with_silent_downloads(mut self) -> Self {
        self.ugc.silent_downloads = true;
        self
    }

    /// A catalog item as the fake currently holds it.
    pub fn workshop_item(&self, id: WorkshopItemId) -> Option<&WorkshopItem> {
        self.ugc.catalog.get(&id)
    }

    /// Updates the fake applied, in order (a completed submission records its update).
    pub fn applied_updates(&self) -> &[(WorkshopItemId, ItemUpdate)] {
        &self.ugc.applied
    }

    /// Plugs a controller in while running (idempotent).
    pub fn plug_controller(&mut self, controller: ControllerId) {
        if !self.controllers.contains(&controller) {
            self.controllers.push(controller);
        }
    }

    /// Unplugs a controller and forgets its action set and scripted state.
    pub fn unplug_controller(&mut self, controller: ControllerId) {
        self.controllers.retain(|c| *c != controller);
        self.action_sets.remove(&controller);
        self.digital.retain(|(c, _), _| *c != controller);
        self.analog.retain(|(c, _), _| *c != controller);
    }

    /// Scripts a digital action press (`true`) or release.
    pub fn set_digital(&mut self, controller: ControllerId, action: &str, down: bool) {
        self.digital.insert((controller, action.to_owned()), down);
    }

    /// Scripts an analog action value.
    pub fn set_analog(&mut self, controller: ControllerId, action: &str, x: f32, y: f32) {
        self.analog.insert((controller, action.to_owned()), (x, y));
    }

    /// Declares which actions an action set contains. Once any set is declared, an
    /// action reads as inactive unless the controller's active set contains it.
    #[must_use]
    pub fn with_action_set(mut self, set: &str, actions: &[&str]) -> Self {
        self.set_defs.insert(
            set.to_owned(),
            actions.iter().map(|a| (*a).to_owned()).collect(),
        );
        self
    }

    /// Scripts the origins `input_glyphs` reports for an action within a set.
    #[must_use]
    pub fn with_action_glyphs(mut self, set: &str, action: &str, glyphs: Vec<ActionGlyph>) -> Self {
        self.glyphs
            .insert((set.to_owned(), action.to_owned()), glyphs);
        self
    }

    fn action_active(&self, controller: ControllerId, action: &str) -> bool {
        if !self.controllers.contains(&controller) {
            return false;
        }
        if self.set_defs.is_empty() {
            return true;
        }
        self.action_sets
            .get(&controller)
            .and_then(|set| self.set_defs.get(set))
            .is_some_and(|actions| actions.contains(action))
    }

    /// Queues an event for the next `run_callbacks`.
    pub fn push_event(&mut self, event: SteamEvent) {
        self.events.push(event);
    }

    /// Recorded call names, in order. Mutating and status-dependent calls are
    /// recorded even when they fail.
    pub fn calls(&self) -> &[String] {
        &self.calls
    }

    /// Number of recorded calls with exactly this name.
    pub fn call_count(&self, name: &str) -> usize {
        self.calls.iter().filter(|c| c.as_str() == name).count()
    }

    /// Rich presence as set by the game.
    pub fn rich_presence(&self) -> &BTreeMap<String, String> {
        &self.rich_presence
    }

    /// Stats as persisted by the last successful `store_stats`.
    pub fn stored_stats(&self) -> &BTreeMap<String, StatValue> {
        &self.stored_stats
    }

    /// Achievements as persisted by the last successful `store_stats`.
    pub fn stored_achievements(&self) -> &BTreeMap<String, bool> {
        &self.stored_achievements
    }

    /// Active action set of a controller.
    pub fn action_set(&self, controller: ControllerId) -> Option<&str> {
        self.action_sets.get(&controller).map(String::as_str)
    }

    fn user_id(&self) -> SteamResult<SteamId> {
        match &self.status {
            SteamStatus::Ready { user, .. } => Ok(user.id),
            _ => Err(self.unavailable()),
        }
    }

    fn record(&mut self, name: &str) {
        self.calls.push(name.to_owned());
    }

    fn require_ready(&self) -> SteamResult<()> {
        if self.status.is_ready() {
            Ok(())
        } else {
            Err(self.unavailable())
        }
    }

    fn require_stats(&self) -> SteamResult<()> {
        if !self.stats_requested {
            Err(SteamError::StatsNotRequested)
        } else if !self.stats_ready {
            Err(SteamError::StatsNotReady)
        } else {
            Ok(())
        }
    }

    fn cloud_bytes(&self) -> usize {
        self.cloud.values().map(|(data, _)| data.len()).sum()
    }
}

impl FakeBackend {
    fn local_user(&self) -> SteamResult<SteamId> {
        match &self.status {
            SteamStatus::Ready { user, .. } => Ok(user.id),
            _ => Err(self.unavailable()),
        }
    }
}

impl LobbyBackend for FakeBackend {
    fn lobby_create(&mut self, _visibility: LobbyVisibility, max_members: u32) -> SteamResult<()> {
        self.record("lobby_create");
        let me = self.local_user()?;
        self.lobby_world.create(me, max_members);
        Ok(())
    }

    fn lobby_join(&mut self, lobby: LobbyId) -> SteamResult<()> {
        self.record("lobby_join");
        let me = self.local_user()?;
        self.lobby_world.join(me, lobby);
        Ok(())
    }

    fn lobby_leave(&mut self, lobby: LobbyId) -> SteamResult<()> {
        self.record("lobby_leave");
        let me = self.local_user()?;
        self.lobby_world.leave(me, lobby)
    }

    fn lobby_request_list(&mut self, filter: &LobbyFilter) -> SteamResult<()> {
        self.record("lobby_request_list");
        self.local_user()?;
        self.lobby_world.request_list(filter);
        Ok(())
    }

    fn lobby_set_data(
        &mut self,
        lobby: LobbyId,
        key: &str,
        value: Option<&str>,
    ) -> SteamResult<()> {
        self.record("lobby_set_data");
        let me = self.local_user()?;
        self.lobby_world.set_data(me, lobby, key, value)
    }

    fn lobby_info(&self, lobby: LobbyId) -> Option<LobbyInfo> {
        self.lobby_world.info(lobby)
    }

    fn lobby_poll(&mut self) -> Vec<LobbyRaw> {
        self.lobby_world.poll()
    }
}
