//! Steam lobbies and matchmaking.
//!
//! [`LobbyBackend`] is the raw, asynchronous Steam surface: requests return at once and
//! the outcome arrives later as [`LobbyRaw`] callbacks, in whatever order Steam delivers
//! them. [`SteamLobbies`] turns that into a small state machine with its own
//! [`LobbyEvent`]s. Normalisation rule: raw events only say *that* something changed;
//! the truth is a snapshot read with [`LobbyBackend::lobby_info`], diffed against the
//! last snapshot this crate reported. Duplicate, late or reordered callbacks therefore
//! produce no duplicate and no missing events.
//!
//! The host publishes its P2P connect identity (its SteamID and virtual port) in the
//! lobby metadata; [`SteamLobbies::connect_client`] turns a joined lobby into a
//! [`SteamClientEndpoint`](crate::SteamClientEndpoint).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use bevy_ecs::prelude::Resource;
use engine_network::Error as NetError;

use crate::error::{SteamError, SteamResult};
use crate::session::SteamSession;
use crate::transport::{SteamClientConfig, SteamClientEndpoint};
use crate::types::{LobbyFilter, LobbyId, LobbyInfo, LobbyVisibility, SteamId, SteamStatus};

/// Metadata key holding the host's SteamID (decimal).
pub const HOST_KEY: &str = "engine.p2p_host";
/// Metadata key holding the host's P2P virtual port (decimal).
pub const PORT_KEY: &str = "engine.p2p_port";

/// Steam's lobby limits.
pub const MAX_LOBBY_MEMBERS: u32 = 250;
const MAX_KEY_BYTES: usize = 255;
const MAX_VALUE_BYTES: usize = 8192;
/// Change callbacks held for a lobby this crate does not know yet.
const MAX_EARLY: usize = 64;

/// Why a join was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EnterError {
    /// The lobby does not exist.
    NotFound,
    /// The lobby is at its member limit.
    Full,
    /// This user may not join.
    NotAllowed,
    /// Any other refusal, with its message.
    Other(String),
}

impl std::fmt::Display for EnterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("the lobby does not exist"),
            Self::Full => f.write_str("the lobby is full"),
            Self::NotAllowed => f.write_str("joining the lobby is not allowed"),
            Self::Other(why) => f.write_str(why),
        }
    }
}

/// One Steam callback, as delivered (possibly out of order).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LobbyRaw {
    /// Reply to `lobby_create`.
    Created(Result<LobbyId, String>),
    /// Reply to `lobby_join` (also delivered to the creator of a lobby).
    Entered {
        /// The lobby.
        lobby: LobbyId,
        /// Success, or why the join was refused.
        result: Result<(), EnterError>,
    },
    /// Reply to `lobby_request_list`.
    List(Result<Vec<LobbyId>, String>),
    /// Members, owner or metadata of the lobby changed; read `lobby_info` for the truth.
    Changed(LobbyId),
}

/// Bounded queue of raw callbacks for backends fed by Steam callbacks that nobody may be
/// draining: `Changed` is coalesced per lobby (only the fact of change matters) and the
/// total is capped, dropping the oldest `Changed` first.
#[derive(Debug, Default)]
#[cfg_attr(not(feature = "steam"), allow(dead_code))]
pub(crate) struct RawQueue {
    items: VecDeque<LobbyRaw>,
}

/// Most callbacks held between polls.
#[cfg_attr(not(feature = "steam"), allow(dead_code))]
pub(crate) const RAW_QUEUE_CAP: usize = 256;

#[cfg_attr(not(feature = "steam"), allow(dead_code))]
impl RawQueue {
    pub(crate) fn push(&mut self, raw: LobbyRaw) {
        if let LobbyRaw::Changed(id) = &raw
            && self
                .items
                .iter()
                .any(|r| matches!(r, LobbyRaw::Changed(other) if other == id))
        {
            return;
        }
        if self.items.len() >= RAW_QUEUE_CAP {
            // Replies to requests are rare and matter; a lost change only delays a diff.
            if let Some(at) = self
                .items
                .iter()
                .position(|r| matches!(r, LobbyRaw::Changed(_)))
            {
                self.items.remove(at);
            } else if matches!(raw, LobbyRaw::Changed(_)) {
                return;
            } else {
                self.items.pop_front();
            }
        }
        self.items.push_back(raw);
    }

    pub(crate) fn drain(&mut self) -> Vec<LobbyRaw> {
        self.items.drain(..).collect()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }
}

/// The Steam lobby surface. All calls are made from the tick thread; requests are
/// asynchronous and answered through [`LobbyBackend::lobby_poll`].
pub trait LobbyBackend {
    /// Requests a new lobby; the reply is [`LobbyRaw::Created`].
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::Rejected`] for a size
    /// the backend refuses.
    fn lobby_create(&mut self, visibility: LobbyVisibility, max_members: u32) -> SteamResult<()>;
    /// Requests to join; the reply is [`LobbyRaw::Entered`].
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready.
    fn lobby_join(&mut self, lobby: LobbyId) -> SteamResult<()>;
    /// Leaves at once; Steam sends no callback for the local user.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::NotFound`] when the
    /// backend knows the lobby does not exist.
    fn lobby_leave(&mut self, lobby: LobbyId) -> SteamResult<()>;
    /// Requests matching lobbies; the reply is [`LobbyRaw::List`].
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::InvalidName`] for a
    /// bad filter key or value.
    fn lobby_request_list(&mut self, filter: &LobbyFilter) -> SteamResult<()>;
    /// Sets (`Some`) or deletes (`None`) a lobby metadata key; the owner only.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when Steam is not ready; [`SteamError::InvalidName`] for a
    /// refused key or value; [`SteamError::NotFound`] for an unknown lobby;
    /// [`SteamError::Rejected`] when not the owner or Steam refuses.
    fn lobby_set_data(&mut self, lobby: LobbyId, key: &str, value: Option<&str>)
    -> SteamResult<()>;
    /// The current state of a lobby this client can see, or `None`.
    fn lobby_info(&self, lobby: LobbyId) -> Option<LobbyInfo>;
    /// Drains callbacks received since the last call.
    fn lobby_poll(&mut self) -> Vec<LobbyRaw>;
}

/// Normalised lobby notifications. Each is delivered exactly once.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LobbyEvent {
    /// The lobby this client created exists and is joined.
    Created {
        /// The new lobby.
        lobby: LobbyId,
    },
    /// Creating a lobby failed.
    CreateFailed {
        /// The message Steam gave.
        reason: String,
    },
    /// A join succeeded.
    Joined {
        /// The joined lobby.
        lobby: LobbyId,
    },
    /// A join was refused.
    JoinFailed {
        /// The lobby that refused.
        lobby: LobbyId,
        /// Why it refused.
        reason: EnterError,
    },
    /// Results of `list`, with metadata.
    ListReceived {
        /// Matching lobbies this client can read.
        lobbies: Vec<LobbyInfo>,
    },
    /// A lobby list request failed.
    ListFailed {
        /// The message Steam gave.
        reason: String,
    },
    /// A member joined a joined lobby.
    MemberJoined {
        /// The lobby.
        lobby: LobbyId,
        /// The new member.
        user: SteamId,
    },
    /// A member left a joined lobby.
    MemberLeft {
        /// The lobby.
        lobby: LobbyId,
        /// The departed member.
        user: SteamId,
    },
    /// The lobby owner changed.
    OwnerChanged {
        /// The lobby.
        lobby: LobbyId,
        /// The new owner.
        owner: SteamId,
    },
    /// A metadata key changed (`value` is `None` when it was removed).
    DataChanged {
        /// The lobby.
        lobby: LobbyId,
        /// The metadata key.
        key: String,
        /// The new value.
        value: Option<String>,
    },
    /// This client is no longer in the lobby (it left, was removed, or the lobby ended).
    Left {
        /// The lobby left.
        lobby: LobbyId,
    },
}

/// The host a joined lobby tells clients to dial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectIdentity {
    /// The host to dial.
    pub host: SteamId,
    /// The host's P2P virtual port.
    pub virtual_port: i32,
}

/// What this client knows about a lobby it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LobbyView {
    /// The lobby.
    pub id: LobbyId,
    /// Its current owner.
    pub owner: SteamId,
    /// Its current members.
    pub members: BTreeSet<SteamId>,
    /// Member limit; `0` when it could not be read.
    pub max_members: u32,
    /// Metadata keys and values.
    pub data: BTreeMap<String, String>,
}

impl LobbyView {
    fn from_info(info: LobbyInfo) -> Self {
        Self {
            id: info.id,
            owner: info.owner,
            members: info.members.into_iter().collect(),
            max_members: info.max_members,
            data: info.data,
        }
    }
}

/// Lobby state machine over a [`SteamSession`]'s lobby backend.
#[must_use]
#[derive(Resource)]
pub struct SteamLobbies {
    session: SteamSession,
    me: SteamId,
    /// Virtual ports to publish for lobbies being created, in request order.
    creating: VecDeque<Option<i32>>,
    joining: BTreeSet<LobbyId>,
    /// Lobbies left while their join was still in flight; a late `Entered` undoes them.
    left_joining: BTreeSet<LobbyId>,
    /// Lobbies whose last snapshot looked gone; a second look confirms (L2).
    suspect: BTreeSet<LobbyId>,
    lists: usize,
    joined: BTreeMap<LobbyId, LobbyView>,
    /// Change callbacks for lobbies not known yet; replayed when they become known.
    early: VecDeque<LobbyId>,
    out: Vec<LobbyEvent>,
}

fn unsupported() -> SteamError {
    SteamError::Rejected("this backend has no lobby support".into())
}

fn check_text(key: &str, value: Option<&str>) -> SteamResult<()> {
    if key.is_empty() || key.len() > MAX_KEY_BYTES || key.contains('\0') {
        return Err(SteamError::InvalidName(key.replace('\0', "\\0")));
    }
    if let Some(value) = value
        && (value.len() > MAX_VALUE_BYTES || value.contains('\0'))
    {
        return Err(SteamError::InvalidName(format!("value of {key:?}")));
    }
    Ok(())
}

impl SteamLobbies {
    /// Lobbies over a ready session.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when the session is not ready.
    pub fn new(session: SteamSession) -> SteamResult<Self> {
        let SteamStatus::Ready { user, .. } = session.status() else {
            return Err(SteamError::Unavailable(
                session
                    .status()
                    .unavailable_reason()
                    .unwrap_or(crate::UnavailableReason::NotRunning),
            ));
        };
        Ok(Self {
            session,
            me: user.id,
            creating: VecDeque::new(),
            joining: BTreeSet::new(),
            left_joining: BTreeSet::new(),
            suspect: BTreeSet::new(),
            lists: 0,
            joined: BTreeMap::new(),
            early: VecDeque::new(),
            out: Vec::new(),
        })
    }

    fn backend<R>(
        &self,
        f: impl FnOnce(&mut dyn LobbyBackend) -> SteamResult<R>,
    ) -> SteamResult<R> {
        self.session.with_backend(|b| match b.lobby_backend() {
            Some(lobby) => f(lobby),
            None => Err(unsupported()),
        })
    }

    /// Creates a lobby; `Created` (or `CreateFailed`) arrives from `poll`.
    ///
    /// # Errors
    ///
    /// [`SteamError::Rejected`] when `max_members` is not 1 to [`MAX_LOBBY_MEMBERS`];
    /// [`SteamError::Rejected`] when the backend has no lobby support, and the errors of
    /// [`LobbyBackend::lobby_create`].
    pub fn create(&mut self, visibility: LobbyVisibility, max_members: u32) -> SteamResult<()> {
        self.create_inner(visibility, max_members, None)
    }

    /// Creates a lobby and publishes this player as the P2P host on `virtual_port`, so
    /// joiners can use [`Self::connect_client`].
    ///
    /// # Errors
    ///
    /// Those of [`Self::create`].
    pub fn create_p2p(
        &mut self,
        visibility: LobbyVisibility,
        max_members: u32,
        virtual_port: i32,
    ) -> SteamResult<()> {
        self.create_inner(visibility, max_members, Some(virtual_port))
    }

    fn create_inner(
        &mut self,
        visibility: LobbyVisibility,
        max_members: u32,
        port: Option<i32>,
    ) -> SteamResult<()> {
        if max_members == 0 || max_members > MAX_LOBBY_MEMBERS {
            return Err(SteamError::Rejected(format!(
                "a lobby holds 1 to {MAX_LOBBY_MEMBERS} members"
            )));
        }
        self.backend(|b| b.lobby_create(visibility, max_members))?;
        self.creating.push_back(port);
        Ok(())
    }

    /// Joins a lobby; `Joined` (or `JoinFailed`) arrives from `poll`. Joining a lobby
    /// this client is already in or joining is a no-op.
    ///
    /// # Errors
    ///
    /// [`SteamError::Rejected`] when the backend has no lobby support, and the errors of
    /// [`LobbyBackend::lobby_join`].
    pub fn join(&mut self, lobby: LobbyId) -> SteamResult<()> {
        if self.joined.contains_key(&lobby) || self.joining.contains(&lobby) {
            return Ok(());
        }
        self.backend(|b| b.lobby_join(lobby))?;
        self.left_joining.remove(&lobby);
        self.joining.insert(lobby);
        Ok(())
    }

    /// Leaves a lobby; `Left` is returned by the next `poll`.
    ///
    /// # Errors
    ///
    /// [`SteamError::NotFound`] when the lobby is neither joined nor being joined; the errors
    /// of [`LobbyBackend::lobby_leave`] (the `Left` event is still queued).
    pub fn leave(&mut self, lobby: LobbyId) -> SteamResult<()> {
        self.suspect.remove(&lobby);
        if self.joined.remove(&lobby).is_some() {
            let result = self.backend(|b| b.lobby_leave(lobby));
            self.out.push(LobbyEvent::Left { lobby });
            return result;
        }
        if self.joining.remove(&lobby) {
            // Steam cannot cancel a join in flight: leave as soon as it completes.
            self.left_joining.insert(lobby);
            self.out.push(LobbyEvent::Left { lobby });
            return Ok(());
        }
        Err(SteamError::NotFound(format!("lobby {}", lobby.0)))
    }

    /// Requests a lobby list; `ListReceived` arrives from `poll`.
    ///
    /// # Errors
    ///
    /// [`SteamError::InvalidName`] for a filter key or value Steam cannot hold;
    /// [`SteamError::Rejected`] when the backend has no lobby support, and the errors of
    /// [`LobbyBackend::lobby_request_list`].
    pub fn list(&mut self, filter: &LobbyFilter) -> SteamResult<()> {
        for (key, value) in &filter.string_equals {
            check_text(key, Some(value))?;
        }
        self.backend(|b| b.lobby_request_list(filter))?;
        self.lists += 1;
        Ok(())
    }

    /// Sets or removes lobby metadata. Only the owner may; the change is reported by
    /// `DataChanged` once Steam confirms it.
    ///
    /// # Errors
    ///
    /// [`SteamError::InvalidName`] for a bad or reserved key or an oversized value;
    /// [`SteamError::NotFound`] when not in the lobby; [`SteamError::Rejected`] when not the
    /// owner; the errors of [`LobbyBackend::lobby_set_data`].
    pub fn set_data(&mut self, lobby: LobbyId, key: &str, value: Option<&str>) -> SteamResult<()> {
        check_text(key, value)?;
        if key == HOST_KEY || key == PORT_KEY {
            return Err(SteamError::InvalidName(format!(
                "{key} is managed by publish_host"
            )));
        }
        self.set_raw(lobby, key, value)
    }

    fn set_raw(&mut self, lobby: LobbyId, key: &str, value: Option<&str>) -> SteamResult<()> {
        let view = self
            .joined
            .get(&lobby)
            .ok_or_else(|| SteamError::NotFound(format!("lobby {}", lobby.0)))?;
        if view.owner != self.me {
            return Err(SteamError::Rejected(
                "only the lobby owner can change lobby data".into(),
            ));
        }
        self.backend(|b| b.lobby_set_data(lobby, key, value))
    }

    /// Publishes this player as the lobby's P2P host (after becoming owner by migration,
    /// call this again so joiners dial the new host).
    ///
    /// # Errors
    ///
    /// [`SteamError::NotFound`] when not in the lobby; [`SteamError::Rejected`] when not the
    /// owner; the errors of [`LobbyBackend::lobby_set_data`].
    pub fn publish_host(&mut self, lobby: LobbyId, virtual_port: i32) -> SteamResult<()> {
        let me = self.me;
        self.set_raw(lobby, HOST_KEY, Some(&me.0.to_string()))?;
        self.set_raw(lobby, PORT_KEY, Some(&virtual_port.to_string()))
    }

    /// This client's SteamID.
    pub fn me(&self) -> SteamId {
        self.me
    }

    /// A joined lobby as last reported.
    pub fn lobby(&self, lobby: LobbyId) -> Option<&LobbyView> {
        self.joined.get(&lobby)
    }

    /// Joined lobbies.
    pub fn joined(&self) -> impl Iterator<Item = &LobbyView> {
        self.joined.values()
    }

    /// The connect identity in a lobby's metadata, only when it names the lobby's current
    /// owner (metadata left by a previous host is stale and ignored).
    pub fn connect_identity(&self, lobby: LobbyId) -> Option<ConnectIdentity> {
        identity_of(self.joined.get(&lobby)?)
    }

    /// Builds a client endpoint that dials the host of a joined lobby.
    ///
    /// # Errors
    ///
    /// [`engine_network::Error::Invalid`] when the lobby has no current P2P host or this player
    /// hosts it, and the errors of [`SteamClientEndpoint::connect_p2p`].
    pub fn connect_client(
        &self,
        lobby: LobbyId,
        config: SteamClientConfig,
    ) -> engine_network::Result<SteamClientEndpoint> {
        let identity = self
            .connect_identity(lobby)
            .ok_or(NetError::Invalid("the lobby has no current P2P host"))?;
        if identity.host == self.me {
            return Err(NetError::Invalid("this player hosts the lobby"));
        }
        SteamClientEndpoint::connect_p2p(
            self.session.clone(),
            identity.host,
            identity.virtual_port,
            config,
        )
    }

    /// Pumps Steam callbacks into normalised events.
    pub fn poll(&mut self) -> Vec<LobbyEvent> {
        // Second look at lobbies that looked gone on the previous poll.
        for lobby in std::mem::take(&mut self.suspect) {
            self.suspect.insert(lobby);
            self.refresh(lobby);
        }
        let raws = self
            .session
            .with_backend(|b| b.lobby_backend().map(|l| l.lobby_poll()))
            .unwrap_or_default();
        for raw in raws {
            self.apply(raw);
        }
        std::mem::take(&mut self.out)
    }

    fn snapshot(&self, lobby: LobbyId) -> Option<LobbyView> {
        self.session
            .with_backend(|b| b.lobby_backend().and_then(|l| l.lobby_info(lobby)))
            .map(LobbyView::from_info)
    }

    fn apply(&mut self, raw: LobbyRaw) {
        match raw {
            LobbyRaw::Created(Ok(id)) => {
                let port = self.creating.pop_front().flatten();
                self.enter(id);
                self.out.push(LobbyEvent::Created { lobby: id });
                if let Some(port) = port {
                    let _ = self.publish_host(id, port);
                }
                self.replay(id);
            }
            LobbyRaw::Created(Err(reason)) => {
                self.creating.pop_front();
                self.out.push(LobbyEvent::CreateFailed { reason });
            }
            LobbyRaw::Entered {
                lobby,
                result: Ok(()),
            } => {
                if self.joined.contains_key(&lobby) {
                    return; // The creator is also told it entered; already handled.
                }
                if !self.joining.contains(&lobby) && self.left_joining.remove(&lobby) {
                    // Left while joining: undo the entry that has now completed.
                    let _ = self.backend(|b| b.lobby_leave(lobby));
                    return;
                }
                if self.joining.remove(&lobby) {
                    self.enter(lobby);
                    self.out.push(LobbyEvent::Joined { lobby });
                    self.replay(lobby);
                } else if !self.creating.is_empty() {
                    // Arrived before `Created`: keep it for the lobby's creation.
                    self.hold(lobby);
                }
            }
            LobbyRaw::Entered {
                lobby,
                result: Err(reason),
            } => {
                self.left_joining.remove(&lobby);
                if self.joining.remove(&lobby) {
                    self.out.push(LobbyEvent::JoinFailed { lobby, reason });
                }
            }
            LobbyRaw::List(result) => {
                if self.lists == 0 {
                    return;
                }
                self.lists -= 1;
                match result {
                    Ok(ids) => {
                        let lobbies = ids
                            .into_iter()
                            .filter_map(|id| {
                                self.session.with_backend(|b| {
                                    b.lobby_backend().and_then(|l| l.lobby_info(id))
                                })
                            })
                            .collect();
                        self.out.push(LobbyEvent::ListReceived { lobbies });
                    }
                    Err(reason) => self.out.push(LobbyEvent::ListFailed { reason }),
                }
            }
            LobbyRaw::Changed(lobby) => {
                if self.joined.contains_key(&lobby) {
                    self.refresh(lobby);
                } else if self.joining.contains(&lobby) || !self.creating.is_empty() {
                    self.hold(lobby);
                }
            }
        }
    }

    fn enter(&mut self, lobby: LobbyId) {
        let view = self.snapshot(lobby).unwrap_or(LobbyView {
            id: lobby,
            owner: self.me,
            members: BTreeSet::from([self.me]),
            max_members: 0,
            data: BTreeMap::new(),
        });
        self.joined.insert(lobby, view);
    }

    fn hold(&mut self, lobby: LobbyId) {
        if self.early.len() >= MAX_EARLY {
            self.early.pop_front();
        }
        self.early.push_back(lobby);
    }

    /// Re-applies change callbacks that arrived before the lobby was known.
    fn replay(&mut self, lobby: LobbyId) {
        let held: Vec<LobbyId> = self.early.drain(..).collect();
        for id in held {
            if id == lobby {
                self.refresh(id);
            } else {
                self.early.push_back(id);
            }
        }
    }

    /// Diffs the lobby's current snapshot against what was last reported.
    fn refresh(&mut self, lobby: LobbyId) {
        let Some(old) = self.joined.get(&lobby).cloned() else {
            return;
        };
        let new = self
            .snapshot(lobby)
            .filter(|view| view.members.contains(&self.me));
        let Some(new) = new else {
            // Gone, or the local user is missing from the members. A single empty read can
            // be transient, so only a second consecutive one ends the membership.
            if self.suspect.remove(&lobby) {
                self.joined.remove(&lobby);
                self.out.push(LobbyEvent::Left { lobby });
            } else {
                self.suspect.insert(lobby);
            }
            return;
        };
        self.suspect.remove(&lobby);
        for user in new.members.difference(&old.members) {
            self.out
                .push(LobbyEvent::MemberJoined { lobby, user: *user });
        }
        for user in old.members.difference(&new.members) {
            self.out.push(LobbyEvent::MemberLeft { lobby, user: *user });
        }
        if new.owner != old.owner {
            self.out.push(LobbyEvent::OwnerChanged {
                lobby,
                owner: new.owner,
            });
        }
        for (key, value) in &new.data {
            if old.data.get(key) != Some(value) {
                self.out.push(LobbyEvent::DataChanged {
                    lobby,
                    key: key.clone(),
                    value: Some(value.clone()),
                });
            }
        }
        for key in old.data.keys().filter(|k| !new.data.contains_key(*k)) {
            self.out.push(LobbyEvent::DataChanged {
                lobby,
                key: key.clone(),
                value: None,
            });
        }
        self.joined.insert(lobby, new);
    }
}

fn identity_of(view: &LobbyView) -> Option<ConnectIdentity> {
    let host = SteamId(view.data.get(HOST_KEY)?.parse().ok()?);
    let virtual_port = view.data.get(PORT_KEY)?.parse().ok()?;
    (host == view.owner).then_some(ConnectIdentity { host, virtual_port })
}

/// Identity published by a lobby listing (before joining). It is only a hint for showing
/// the lobby: listings need not expose the owner, so it is **not** checked against it.
/// Never dial it; join the lobby and use [`SteamLobbies::connect_identity`] or
/// [`SteamLobbies::connect_client`], which verify the host against the current owner.
pub fn listed_identity(info: &LobbyInfo) -> Option<ConnectIdentity> {
    let host = SteamId(info.data.get(HOST_KEY)?.parse().ok()?);
    let virtual_port = info.data.get(PORT_KEY)?.parse().ok()?;
    // Listings may not expose the owner; the join re-checks it against the owner.
    Some(ConnectIdentity { host, virtual_port })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_are_coalesced_per_lobby_and_the_queue_is_capped() {
        let mut queue = RawQueue::default();
        for _ in 0..1000 {
            queue.push(LobbyRaw::Changed(LobbyId(1)));
        }
        assert_eq!(queue.len(), 1);
        for id in 0..10_000 {
            queue.push(LobbyRaw::Changed(LobbyId(id)));
        }
        assert_eq!(queue.len(), RAW_QUEUE_CAP);
        // Replies survive a flood of changes.
        queue.push(LobbyRaw::Created(Ok(LobbyId(7))));
        for id in 20_000..30_000 {
            queue.push(LobbyRaw::Changed(LobbyId(id)));
        }
        let drained = queue.drain();
        assert!(drained.len() <= RAW_QUEUE_CAP);
        assert!(drained.contains(&LobbyRaw::Created(Ok(LobbyId(7)))));
        assert_eq!(queue.len(), 0);
    }
}
