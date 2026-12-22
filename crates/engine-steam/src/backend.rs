//! The backend trait. Every method defaults to "unavailable" for the backend's
//! current status, so a backend only overrides what it supports.

use std::net::SocketAddr;

use crate::error::{SteamError, SteamResult};
use crate::net::*;
use crate::types::*;
use crate::workshop::{ItemState, ItemUpdate, RequestId, UgcQuery, UgcRaw, UpdateProgress};

/// Abstraction over the Steamworks API.
///
/// All calls are made from the tick thread; `run_callbacks` is called once per
/// tick and returns the events produced since the last call.
///
/// Every fallible method returns [`SteamBackend::unavailable`] by default. The
/// `# Errors` sections also list what a backend that implements the method reports.
pub trait SteamBackend {
    /// Current availability.
    fn status(&self) -> SteamStatus;

    /// Error for a call made while unavailable (or not supported by this backend).
    fn unavailable(&self) -> SteamError {
        match self.status().unavailable_reason() {
            Some(reason) => SteamError::Unavailable(reason),
            None => SteamError::Rejected("operation not supported by this backend".into()),
        }
    }

    /// Initialises the backend (idempotent) and returns the resulting status.
    ///
    /// `app_id` forces an App ID; `None` uses the launch environment
    /// (`steam_appid.txt` for development runs). Backends that need no setup
    /// keep the default, which only reports the current status.
    fn init(&mut self, _app_id: Option<AppId>) -> SteamStatus {
        self.status()
    }

    /// Pumps Steam callbacks and returns new events.
    fn run_callbacks(&mut self) -> Vec<SteamEvent> {
        Vec::new()
    }

    /// Returns `true` when Steam is relaunching the game through the client.
    ///
    /// # Errors
    ///
    /// [`SteamBackend::unavailable`] from a backend without this call; `RealBackend` never
    /// fails it.
    fn restart_app_if_necessary(&mut self, _app_id: AppId) -> SteamResult<bool> {
        Err(self.unavailable())
    }
    /// Creates an auth session ticket for the signed-in user.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] when Steam
    /// has no ticket yet (pump `run_callbacks` and retry).
    fn auth_session_ticket(&mut self) -> SteamResult<AuthTicket> {
        Err(self.unavailable())
    }
    /// Cancels a ticket returned by `auth_session_ticket`.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::NotFound`] when the
    /// backend does not know the handle.
    fn cancel_auth_ticket(&mut self, _handle: u32) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Opens the Steam overlay on a dialog.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::InvalidName`] when
    /// the dialog name is refused.
    fn activate_overlay(&mut self, _dialog: &str) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Sets (`Some`) or clears (`None`) a rich presence key.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::InvalidName`] for a
    /// NUL byte in the key or value; [`SteamError::Rejected`] when Steam refuses the key.
    fn set_rich_presence(&mut self, _key: &str, _value: Option<&str>) -> SteamResult<()> {
        Err(self.unavailable())
    }

    // Achievements and stats.
    /// Requests the signed-in user's stats and achievements.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn request_current_stats(&mut self) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Whether an achievement is unlocked.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::StatsNotRequested`]
    /// before `request_current_stats`; [`SteamError::StatsNotReady`] until Steam has delivered
    /// the stats; [`SteamError::NotFound`] for an unknown name; [`SteamError::InvalidName`] for
    /// a refused name.
    fn achievement(&self, _name: &str) -> SteamResult<bool> {
        Err(self.unavailable())
    }
    /// Unlocks (`true`) or clears an achievement; `store_stats` persists it.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::StatsNotRequested`]
    /// before `request_current_stats`; [`SteamError::StatsNotReady`] until Steam has delivered
    /// the stats; [`SteamError::NotFound`] or [`SteamError::Rejected`] for an unknown or
    /// refused name; [`SteamError::InvalidName`] for a refused name.
    fn set_achievement(&mut self, _name: &str, _unlocked: bool) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Reads a stat.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::StatsNotRequested`]
    /// before `request_current_stats`; [`SteamError::StatsNotReady`] until Steam has delivered
    /// the stats; [`SteamError::NotFound`] for an unknown name; [`SteamError::InvalidName`] for
    /// a refused name.
    fn stat(&self, _name: &str) -> SteamResult<StatValue> {
        Err(self.unavailable())
    }
    /// Writes a stat; `store_stats` persists it.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::StatsNotRequested`]
    /// before `request_current_stats`; [`SteamError::StatsNotReady`] until Steam has delivered
    /// the stats; [`SteamError::NotFound`] or [`SteamError::Rejected`] for an unknown name, a
    /// different type or a refused write; [`SteamError::InvalidName`] for a refused name.
    fn set_stat(&mut self, _name: &str, _value: StatValue) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Persists changed stats and achievements.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::StatsNotRequested`]
    /// before `request_current_stats`; [`SteamError::Rejected`] when Steam refuses the store.
    fn store_stats(&mut self) -> SteamResult<()> {
        Err(self.unavailable())
    }

    // Remote storage (Steam Cloud).
    /// Whether Steam Cloud is enabled for the app.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn cloud_enabled_for_app(&self) -> SteamResult<bool> {
        Err(self.unavailable())
    }
    /// Whether Steam Cloud is enabled for the signed-in account.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn cloud_enabled_for_account(&self) -> SteamResult<bool> {
        Err(self.unavailable())
    }
    /// True when Cloud is enabled for both the app and the account.
    ///
    /// # Errors
    ///
    /// Those of [`Self::cloud_enabled_for_app`] and [`Self::cloud_enabled_for_account`].
    fn cloud_enabled(&self) -> SteamResult<bool> {
        Ok(self.cloud_enabled_for_app()? && self.cloud_enabled_for_account()?)
    }
    /// Last-modified time of a cloud file, in Unix seconds.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::InvalidName`] for an
    /// unsafe file name; [`SteamError::NotFound`] when there is no such file.
    fn cloud_timestamp(&self, _name: &str) -> SteamResult<i64> {
        Err(self.unavailable())
    }
    /// Names of all cloud files.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn cloud_list(&self) -> SteamResult<Vec<String>> {
        Err(self.unavailable())
    }
    /// Reads a whole cloud file.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::InvalidName`] for an
    /// unsafe file name; [`SteamError::NotFound`] when there is no such file;
    /// [`SteamError::Rejected`] when reading fails.
    fn cloud_read(&self, _name: &str) -> SteamResult<Vec<u8>> {
        Err(self.unavailable())
    }
    /// Creates or replaces a cloud file.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::InvalidName`] for an
    /// unsafe file name; [`SteamError::CloudDisabled`] when Cloud is off;
    /// [`SteamError::QuotaExceeded`] when the write does not fit; [`SteamError::Rejected`] when
    /// Steam did not store the file.
    fn cloud_write(&mut self, _name: &str, _data: &[u8]) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Deletes a cloud file.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::InvalidName`] for an
    /// unsafe file name; [`SteamError::NotFound`] when there is no such file.
    fn cloud_delete(&mut self, _name: &str) -> SteamResult<()> {
        Err(self.unavailable())
    }

    // Lobbies.
    /// Creates a lobby synchronously. `RealBackend` does not implement it (use
    /// [`crate::LobbyBackend`]).
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamBackend::unavailable`] from
    /// a backend without this call.
    fn create_lobby(
        &mut self,
        _visibility: LobbyVisibility,
        _max_members: u32,
    ) -> SteamResult<LobbyId> {
        Err(self.unavailable())
    }
    /// Joins a lobby synchronously. `RealBackend` does not implement it (use
    /// [`crate::LobbyBackend`]).
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::NotFound`] for an
    /// unknown lobby; [`SteamError::LobbyFull`] at the member limit.
    fn join_lobby(&mut self, _lobby: LobbyId) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Leaves a lobby synchronously. `RealBackend` does not implement it (use
    /// [`crate::LobbyBackend`]).
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::NotFound`] for an
    /// unknown lobby.
    fn leave_lobby(&mut self, _lobby: LobbyId) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Lists lobbies that match a filter. `RealBackend` does not implement it (use
    /// [`crate::LobbyBackend`]).
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamBackend::unavailable`] from
    /// a backend without this call.
    fn list_lobbies(&mut self, _filter: &LobbyFilter) -> SteamResult<Vec<LobbyInfo>> {
        Err(self.unavailable())
    }
    /// Sets a lobby metadata key. `RealBackend` does not implement it (use
    /// [`crate::LobbyBackend`]).
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::NotFound`] for an
    /// unknown lobby.
    fn set_lobby_data(&mut self, _lobby: LobbyId, _key: &str, _value: &str) -> SteamResult<()> {
        Err(self.unavailable())
    }

    // Workshop (user generated content).
    /// Subscribes to a Workshop item synchronously. `RealBackend` does not implement it (use
    /// [`Self::ugc_subscribe`]).
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamBackend::unavailable`] from
    /// a backend without this call.
    fn subscribe_item(&mut self, _item: WorkshopItemId) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Unsubscribes from a Workshop item synchronously. `RealBackend` does not implement it
    /// (use [`Self::ugc_subscribe`]).
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamBackend::unavailable`] from
    /// a backend without this call.
    fn unsubscribe_item(&mut self, _item: WorkshopItemId) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Ids of the subscribed Workshop items.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn subscribed_items(&self) -> SteamResult<Vec<WorkshopItemId>> {
        Err(self.unavailable())
    }
    /// Install details of a Workshop item, or `None` when not installed.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn installed_item(&self, _item: WorkshopItemId) -> SteamResult<Option<InstalledItem>> {
        Err(self.unavailable())
    }

    // Workshop service (see `UgcService`). Requests are asynchronous and answered through
    // `ugc_poll`; the sync `subscribe_item`/`unsubscribe_item` above are the S1 sketch.
    /// Asks Steam to create an empty Workshop item.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] when too
    /// many replies are waiting to be polled.
    fn ugc_create_item(&mut self) -> SteamResult<RequestId> {
        Err(self.unavailable())
    }
    /// Updates and submits an item in one step (Steam's start-update then submit).
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] when too
    /// many replies are waiting to be polled or the binding refuses a value or path;
    /// [`SteamError::InvalidName`] for a NUL byte in a text or tag. Refusals by Steam after
    /// that arrive as a reply.
    fn ugc_submit_item(
        &mut self,
        _item: WorkshopItemId,
        _update: &ItemUpdate,
    ) -> SteamResult<RequestId> {
        Err(self.unavailable())
    }
    /// Progress of an in-flight submission, or `None` when unknown or finished.
    fn ugc_update_progress(&self, _request: RequestId) -> Option<UpdateProgress> {
        None
    }
    /// Subscribes to (`true`) or unsubscribes from an item.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] when too
    /// many replies are waiting to be polled.
    fn ugc_subscribe(&mut self, _item: WorkshopItemId, _subscribe: bool) -> SteamResult<RequestId> {
        Err(self.unavailable())
    }
    /// An empty `ById` list is answered with an empty page.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] when too
    /// many replies are waiting to be polled or Steam refuses to create the query;
    /// [`SteamError::InvalidName`] for a NUL byte in the search text or a tag.
    fn ugc_query(&mut self, _query: &UgcQuery) -> SteamResult<RequestId> {
        Err(self.unavailable())
    }
    /// Local state of a Workshop item.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn ugc_item_state(&self, _item: WorkshopItemId) -> SteamResult<ItemState> {
        Err(self.unavailable())
    }
    /// Asks Steam to download or update a subscribed item.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] when the
    /// item is not subscribed or Steam refuses the download.
    fn ugc_download(&mut self, _item: WorkshopItemId, _high_priority: bool) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Bytes `(done, total)` of an item that is downloading.
    fn ugc_download_progress(&self, _item: WorkshopItemId) -> Option<(u64, u64)> {
        None
    }
    /// Stops watching a submission whose reply never came.
    fn ugc_forget_update(&mut self, _request: RequestId) {}
    /// Drains finished requests.
    fn ugc_poll(&mut self) -> Vec<UgcRaw> {
        Vec::new()
    }

    // Steam Input.
    /// Handles of the connected controllers.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] before
    /// [`Self::input_init`].
    fn controllers(&self) -> SteamResult<Vec<ControllerId>> {
        Err(self.unavailable())
    }
    /// Makes an action set active on a controller.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] before
    /// [`Self::input_init`]; [`SteamError::NotFound`] for an unknown set or controller;
    /// [`SteamError::InvalidName`] for a refused name.
    fn activate_action_set(&mut self, _controller: ControllerId, _set: &str) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Initialises Steam Input for explicit `input_run_frame` calls (idempotent).
    /// `manifest` loads a local action manifest (development; shipped games get theirs
    /// from the app's Steamworks configuration).
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::InvalidName`] for a
    /// manifest path that is not UTF-8 or holds NUL; [`SteamError::Rejected`] when Steam
    /// refuses the manifest or does not initialise Steam Input.
    fn input_init(&mut self, _manifest: Option<&std::path::Path>) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Synchronises Steam Input with the latest controller state; call once per tick
    /// before reading `controllers` or action data.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] before
    /// [`Self::input_init`].
    fn input_run_frame(&mut self) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// State of a digital action on a controller.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] before
    /// [`Self::input_init`]; [`SteamError::NotFound`] for an unknown action name;
    /// [`SteamError::InvalidName`] for a refused name.
    fn input_digital(
        &self,
        _controller: ControllerId,
        _action: &str,
    ) -> SteamResult<DigitalActionState> {
        Err(self.unavailable())
    }
    /// State of an analog action on a controller.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] before
    /// [`Self::input_init`]; [`SteamError::NotFound`] for an unknown action name;
    /// [`SteamError::InvalidName`] for a refused name.
    fn input_analog(
        &self,
        _controller: ControllerId,
        _action: &str,
    ) -> SteamResult<AnalogActionState> {
        Err(self.unavailable())
    }
    /// Display data for the controls an action is bound to within an action set.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] before
    /// [`Self::input_init`]; [`SteamError::NotFound`] for an unknown controller, set or action;
    /// [`SteamError::InvalidName`] for a refused name.
    fn input_glyphs(
        &self,
        _controller: ControllerId,
        _set: &str,
        _action: &str,
        _kind: InputActionKind,
    ) -> SteamResult<Vec<ActionGlyph>> {
        Err(self.unavailable())
    }

    /// The lobby surface of this backend, if it has one (see [`crate::SteamLobbies`]).
    fn lobby_backend(&mut self) -> Option<&mut dyn crate::LobbyBackend> {
        None
    }

    // Networking Sockets. Connections and listen sockets are identified by backend-owned
    // ids; `net_poll_events` reports what happened since the last call.

    /// Starts the asynchronous Steam Datagram Relay initialisation (idempotent).
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn net_init_relay(&mut self) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// State of the relay network.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn net_relay_status(&self) -> SteamResult<RelayStatus> {
        Err(self.unavailable())
    }
    /// Largest message `net_send` accepts.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn net_max_message_size(&self) -> SteamResult<usize> {
        Err(self.unavailable())
    }
    /// Listens for `ConnectP2P` peers on a virtual port.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] when the
    /// listen socket cannot be created.
    fn net_listen_p2p(&mut self, _virtual_port: i32) -> SteamResult<NetListenId> {
        Err(self.unavailable())
    }
    /// Listens for `ConnectByIPAddress` clients on a UDP address.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] when the
    /// listen socket cannot be created or the address is in use.
    fn net_listen_ip(&mut self, _addr: SocketAddr) -> SteamResult<NetListenId> {
        Err(self.unavailable())
    }
    /// Closes a listen socket.
    ///
    /// # Errors
    ///
    /// [`SteamError::ConnectionClosed`] when the socket does not exist;
    /// [`SteamBackend::unavailable`] from a backend without networking or one that is not
    /// ready.
    fn net_close_listen(&mut self, _listen: NetListenId) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Dials a player by SteamID on a virtual port.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] when the
    /// connection cannot be started.
    fn net_connect_p2p(&mut self, _peer: SteamId, _virtual_port: i32) -> SteamResult<NetConnId> {
        Err(self.unavailable())
    }
    /// Dials a UDP address.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] when the
    /// connection cannot be started.
    fn net_connect_ip(&mut self, _addr: SocketAddr) -> SteamResult<NetConnId> {
        Err(self.unavailable())
    }
    /// Accepts a connection request.
    ///
    /// # Errors
    ///
    /// [`SteamError::ConnectionClosed`] when there is no such pending request;
    /// [`SteamError::Rejected`] when Steam fails to accept it; [`SteamBackend::unavailable`]
    /// from a backend without networking or one that is not ready.
    fn net_accept(&mut self, _conn: NetConnId) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Closes (or rejects) a connection; `linger` tries to flush queued reliable data first.
    ///
    /// # Errors
    ///
    /// [`SteamError::ConnectionClosed`] when the connection does not exist;
    /// [`SteamBackend::unavailable`] from a backend without networking or one that is not
    /// ready.
    fn net_close(&mut self, _conn: NetConnId, _reason: &str, _linger: bool) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Queues one message. `SendQueueFull` means Steam's send buffer is full.
    ///
    /// # Errors
    ///
    /// [`SteamError::ConnectionClosed`] when the connection has ended;
    /// [`SteamError::SendQueueFull`] when the send buffer is full;
    /// [`SteamError::MessageTooLarge`] over the size limit; [`SteamError::Rejected`] for
    /// another Steam failure; [`SteamBackend::unavailable`] from a backend without networking
    /// or one that is not ready.
    fn net_send(
        &mut self,
        _conn: NetConnId,
        _data: &[u8],
        _flags: NetSendFlags,
    ) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Sends anything held back by the Nagle timer.
    ///
    /// # Errors
    ///
    /// [`SteamError::ConnectionClosed`] when the connection does not exist;
    /// [`SteamError::Rejected`] when Steam fails to flush; [`SteamBackend::unavailable`] from a
    /// backend without networking or one that is not ready.
    fn net_flush(&mut self, _conn: NetConnId) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Dequeues up to `max` received messages.
    ///
    /// # Errors
    ///
    /// [`SteamError::ConnectionClosed`] when the connection does not exist or Steam cannot read
    /// it; [`SteamBackend::unavailable`] from a backend without networking or one that is not
    /// ready.
    fn net_receive(&mut self, _conn: NetConnId, _max: usize) -> SteamResult<Vec<Vec<u8>>> {
        Err(self.unavailable())
    }
    /// What happened on listen sockets, connections and auth sessions since the last call.
    fn net_poll_events(&mut self) -> Vec<NetEvent> {
        Vec::new()
    }
    /// Telemetry of a connection, or `None` when unknown.
    fn net_conn_stats(&self, _conn: NetConnId) -> Option<NetConnStats> {
        None
    }
    /// Starts validating a remote user's auth session ticket; the verdict arrives as
    /// `NetEvent::AuthResult`.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] when Steam
    /// refuses the ticket.
    fn net_begin_auth(&mut self, _user: SteamId, _ticket: &[u8]) -> SteamResult<()> {
        Err(self.unavailable())
    }
    /// Ends the auth session of a user.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn net_end_auth(&mut self, _user: SteamId) -> SteamResult<()> {
        Err(self.unavailable())
    }
}

/// Steam Cloud file names are relative, `/`-separated and may not escape upward.
#[cfg_attr(not(any(feature = "steam", feature = "testing")), allow(dead_code))]
pub(crate) fn valid_cloud_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('/')
        && !name.contains('\\')
        && !name.contains(':')
        && !name.contains('\0')
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}
