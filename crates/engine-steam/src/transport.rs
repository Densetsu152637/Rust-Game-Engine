//! Steam Networking Sockets as an [`engine_network::MessageEndpoint`].
//!
//! [`SteamServerEndpoint`] listens (P2P virtual port or UDP address) and
//! [`SteamClientEndpoint`] dials. Both run on a [`SteamSession`]: every Steam call goes
//! through the session's backend on the tick thread, and the session lock is held only
//! for the duration of one backend call. The identity and authentication design, the
//! wire format and the limits are documented in `docs/steam.md` (Networking Sockets
//! transport).

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use engine_network::{Delivery, Error, LinkEvent, LinkStats, PeerId, Result};

use crate::error::SteamError;
use crate::net::*;
use crate::session::SteamSession;
use crate::types::{AuthTicket, SteamId, SteamStatus};
use crate::wire;

mod endpoint;
mod handshake;
mod link;
mod receive;
mod setup;

pub use endpoint::{SteamClientEndpoint, SteamServerEndpoint};

/// Where a server listens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteamListen {
    /// `ConnectP2P` peers by Steam identity, through the relay network.
    P2p {
        /// The virtual port to listen on.
        virtual_port: i32,
    },
    /// `ConnectByIPAddress` clients over UDP. The client address is not authenticated.
    Ip(SocketAddr),
}

/// How a server proves who a connecting client is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthPolicy {
    /// Require a valid auth session ticket for the SteamID the client claims.
    Ticket,
    /// Trust the SteamID Steam authenticated for the P2P connection and skip the ticket.
    /// Refused for IP listeners. Intended for single-account loopback tests, where Steam
    /// allows one auth session per SteamID in a process.
    IdentityOnly,
}

/// Resource limits shared by both endpoints.
#[derive(Debug, Clone)]
pub struct SteamLimits {
    /// Admitted plus still-handshaking peers a server accepts.
    pub max_peers: usize,
    /// Time from connection start to admission.
    pub handshake_timeout: Duration,
    /// Time a client waits for the relay network before giving up.
    pub relay_timeout: Duration,
    /// Connection requests held while `max_accepts` is exhausted; further ones are rejected.
    pub max_pending_requests: usize,
}

impl Default for SteamLimits {
    fn default() -> Self {
        Self {
            max_peers: 16,
            handshake_timeout: Duration::from_secs(10),
            relay_timeout: Duration::from_secs(30),
            max_pending_requests: 64,
        }
    }
}

/// Server construction parameters.
#[derive(Debug, Clone)]
pub struct SteamServerConfig {
    /// Where to listen.
    pub listen: SteamListen,
    /// How clients prove who they are.
    pub auth: AuthPolicy,
    /// Resource limits.
    pub limits: SteamLimits,
}

impl SteamServerConfig {
    /// A P2P server on `virtual_port` requiring auth tickets.
    ///
    /// ```
    /// use engine_steam::{AuthPolicy, SteamServerConfig};
    ///
    /// let config = SteamServerConfig::p2p(0);
    /// assert_eq!(config.auth, AuthPolicy::Ticket);
    /// ```
    #[must_use]
    pub fn p2p(virtual_port: i32) -> Self {
        Self {
            listen: SteamListen::P2p { virtual_port },
            auth: AuthPolicy::Ticket,
            limits: SteamLimits::default(),
        }
    }

    /// A UDP server on `addr` requiring auth tickets.
    #[must_use]
    pub fn ip(addr: SocketAddr) -> Self {
        Self {
            listen: SteamListen::Ip(addr),
            auth: AuthPolicy::Ticket,
            limits: SteamLimits::default(),
        }
    }

    /// Sets how clients are authenticated.
    #[must_use]
    pub fn with_auth(mut self, auth: AuthPolicy) -> Self {
        self.auth = auth;
        self
    }

    /// Sets the resource limits.
    #[must_use]
    pub fn with_limits(mut self, limits: SteamLimits) -> Self {
        self.limits = limits;
        self
    }
}

/// Client construction parameters.
#[derive(Debug, Clone, Default)]
pub struct SteamClientConfig {
    /// Resource limits.
    pub limits: SteamLimits,
    /// The server's SteamID, when known out of band. A P2P client always expects the
    /// SteamID it dialed; an IP client verifies the server only when this is set (the
    /// check compares a claim, it is not proof: see `docs/steam.md`).
    pub expected_server: Option<SteamId>,
}

fn steam_error(error: SteamError) -> Error {
    Error::Io(io::Error::other(error.to_string()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Server: accepted, waiting for the connection to complete.
    Accepting,
    /// Server: connected, waiting for the client's Hello.
    AwaitHello,
    /// Server: ticket submitted, waiting for Steam's verdict.
    Authenticating(SteamId),
    /// Client: connecting.
    Dialing,
    /// Client: connected, waiting for an auth ticket to send Hello.
    NeedTicket,
    /// Client: Hello sent, waiting for Accept.
    AwaitAccept,
    Admitted,
}

struct Peer {
    conn: NetConnId,
    state: State,
    deadline: Instant,
    steam_id: Option<SteamId>,
    remote: NetRemote,
    send_seq: [u32; 16],
    recv_newest: [Option<u32>; 16],
    /// Received frames that did not fit the byte budget; processed first next poll.
    stash: VecDeque<Vec<u8>>,
    stats: LinkStats,
    dirty: bool,
    /// Why the transport ended; the peer is removed once its received data is drained.
    closed: Option<String>,
    auth_user: Option<SteamId>,
}

impl Peer {
    fn new(conn: NetConnId, state: State, remote: NetRemote, deadline: Instant) -> Self {
        Self {
            conn,
            state,
            deadline,
            steam_id: None,
            remote,
            send_seq: [0; 16],
            recv_newest: [None; 16],
            stash: VecDeque::new(),
            stats: LinkStats::default(),
            dirty: false,
            closed: None,
            auth_user: None,
        }
    }
}

enum Role {
    Server {
        listen: NetListenId,
        auth: AuthPolicy,
    },
    Client {
        dial: Option<Dial>,
        expected: Option<SteamId>,
        ticket: Option<AuthTicket>,
    },
}

#[derive(Clone, Copy)]
enum Target {
    P2p { host: SteamId, virtual_port: i32 },
    Ip(SocketAddr),
}

#[derive(Clone, Copy)]
struct Dial {
    target: Target,
    started: Instant,
}

/// Concurrent validations one SteamID may have when the claimant is not Steam-authenticated.
const MAX_PENDING_PER_USER: usize = 1;

/// Frames requested from the backend per call.
const RECEIVE_BATCH: usize = 8;

/// Remaining work in one `poll`.
struct Budget {
    messages: usize,
    bytes: usize,
    consumed: bool,
}

impl Budget {
    fn fits(&self, len: usize) -> bool {
        self.messages > 0 && (len <= self.bytes || !self.consumed)
    }
    fn take(&mut self, len: usize) {
        self.messages -= 1;
        self.bytes = self.bytes.saturating_sub(len);
        self.consumed = true;
    }
}

/// Everything the server and client endpoints share.
struct Core {
    session: SteamSession,
    /// This endpoint's id in the session's networking event router.
    owner: u32,
    role: Role,
    limits: SteamLimits,
    me: SteamId,
    max_message: usize,
    peers: BTreeMap<PeerId, Peer>,
    by_conn: BTreeMap<NetConnId, PeerId>,
    backlog: VecDeque<NetEvent>,
    next_peer: PeerId,
    rotate: usize,
    out: Vec<LinkEvent>,
}

impl Core {
    fn new(session: SteamSession, role: Role, limits: SteamLimits) -> Result<Self> {
        let me = match session.status() {
            SteamStatus::Ready { user, .. } => user.id,
            other => {
                let reason = other
                    .unavailable_reason()
                    .map_or_else(|| "not ready".into(), |r| r.to_string());
                return Err(Error::Io(io::Error::other(format!(
                    "Steam unavailable: {reason}"
                ))));
            }
        };
        let max_message = session
            .with_backend(|b| b.net_max_message_size())
            .map_err(steam_error)?;
        if max_message <= wire::overhead(Delivery::UnreliableSequenced) {
            return Err(Error::Invalid("Steam message limit is too small"));
        }
        let owner = session.net_register();
        Ok(Self {
            session,
            owner,
            role,
            limits,
            me,
            max_message,
            peers: BTreeMap::new(),
            by_conn: BTreeMap::new(),
            backlog: VecDeque::new(),
            next_peer: 1,
            rotate: 0,
            out: Vec::new(),
        })
    }

    fn is_server(&self) -> bool {
        matches!(self.role, Role::Server { .. })
    }

    fn relay_status(&self) -> RelayStatus {
        self.session
            .with_backend(|b| b.net_relay_status())
            .unwrap_or(RelayStatus::NotStarted)
    }

    fn admitted(&self, peer: PeerId) -> Option<&Peer> {
        self.peers.get(&peer).filter(|p| p.state == State::Admitted)
    }

    fn max_payload(&self, delivery: Delivery) -> usize {
        self.max_message - wire::overhead(delivery)
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        let ids: Vec<PeerId> = self.peers.keys().copied().collect();
        for id in ids {
            self.remove_peer(id, "endpoint dropped", false, false);
        }
        match &mut self.role {
            Role::Server { listen, .. } => {
                let listen = *listen;
                self.session.with_backend(|b| {
                    let _ = b.net_close_listen(listen);
                });
            }
            Role::Client { ticket, .. } => {
                if let Some(ticket) = ticket.take() {
                    self.session.with_backend(|b| {
                        let _ = b.cancel_auth_ticket(ticket.handle);
                    });
                }
            }
        }
        self.session.net_unregister(self.owner);
    }
}
