//! Opt-in authoritative replication over explicit trusted-LAN TCP or authenticated TLS 1.3.
//! No socket is opened until `Server::bind` or `Client::connect` is called.
//!
//! ```
//! use engine_network::{Client, ClientConfig, PollBudget, Server, ServerConfig, ServerEvent};
//! use std::{thread, time::Duration};
//!
//! let mut server = Server::bind(ServerConfig::default())?;
//! let mut client = Client::connect(ClientConfig::new(server.local_addr()?))?;
//! let mut admitted = false;
//! for _ in 0..1000 {
//!     for event in server.poll(PollBudget::default())? {
//!         admitted |= matches!(event, ServerEvent::Connected(_));
//!     }
//!     client.poll(PollBudget::default())?;
//!     if admitted && client.is_connected() {
//!         break;
//!     }
//!     thread::sleep(Duration::from_millis(1));
//! }
//! assert!(admitted && client.is_connected());
//! # Ok::<(), engine_network::Error>(())
//! ```
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
pub mod channel;
mod conditions;
#[cfg(feature = "testing")]
pub mod contract;
mod endpoint;
mod framing;
mod security;
mod state;
mod transport;

pub use channel::{
    Delivery, Lane, LinkEvent, LinkStats, MessageEndpoint, SERVER_PEER, TransportKind,
};
pub use conditions::{ConditionedEndpoint, Conditioner, Fate, NetworkConditions};
pub use endpoint::{
    Client, ClientConfig, ClientEvent, PROTOCOL_VERSION, Server, ServerConfig, ServerEvent,
};
/// The exact rustls version this crate links, re-exported so callers of the
/// `from_rustls_config` constructors build configurations without a version mismatch.
pub use rustls;
pub use rustls::pki_types::{CertificateDer, PrivateKeyDer};
pub use security::{
    ClientSecurity, SecurityLimits, ServerSecurity, TCP_ALPN, TransportSecurity, tls,
};
use serde::{Deserialize, Serialize};
pub use state::{EntitySnapshot, ReplicationState, Snapshot};
use std::{fmt, io, time::Duration};

/// Identifier of one remote endpoint. [`SERVER_PEER`] (0) is a client's server.
pub type PeerId = u64;
/// Result of this crate's fallible operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Failure of an engine network operation. No variant carries key material or payload bytes.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A socket operation failed.
    Io(io::Error),
    /// The peer or connection broke the protocol, a deadline or a receive cap.
    Protocol(&'static str),
    /// A caller argument, configuration value or piece of data was rejected.
    Invalid(&'static str),
    /// A bounded reliable queue has no room; nothing was queued.
    QueueFull,
    /// The connection is closed.
    Disconnected,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "network I/O: {e}"),
            Self::Protocol(e) => write!(f, "network protocol: {e}"),
            Self::Invalid(e) => write!(f, "invalid network data: {e}"),
            Self::QueueFull => f.write_str("network outbound queue is full"),
            Self::Disconnected => f.write_str("network peer disconnected"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// Hard limits, checked before allocation/queue insertion. Application configuration is trusted.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Largest wire frame body (at least 64 bytes).
    pub max_frame_bytes: usize,
    /// Outbound bytes queued per connection (at least one maximum frame plus its prefix).
    pub max_queued_bytes: usize,
    /// Outbound frames queued per connection.
    pub max_queued_frames: usize,
    /// Connections a server holds, including unauthenticated ones.
    pub max_peers: usize,
    /// Entities per snapshot and ownership grants per server.
    pub max_entities: usize,
    /// Longest entity ID in bytes.
    pub max_id_bytes: usize,
    /// Messages read per connection per poll.
    pub max_messages_per_poll: usize,
    /// Bytes read or written per connection per poll.
    pub max_bytes_per_poll: usize,
    /// How far an input tick may run ahead of the last published snapshot.
    pub max_input_tick_lead: u64,
    /// Silence after which a connection is dropped.
    pub idle_timeout: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_frame_bytes: 256 * 1024,
            max_queued_bytes: 1024 * 1024,
            max_queued_frames: 32,
            max_peers: 16,
            max_entities: 1024,
            max_id_bytes: 128,
            max_messages_per_poll: 64,
            max_bytes_per_poll: 256 * 1024,
            max_input_tick_lead: 256,
            idle_timeout: Duration::from_secs(30),
        }
    }
}
impl Limits {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.max_frame_bytes < 64
            || self.max_frame_bytes > u32::MAX as usize
            || self.max_queued_bytes < self.max_frame_bytes.saturating_add(4)
            || self.max_queued_frames == 0
            || self.max_peers == 0
            || self.max_entities == 0
            || self.max_id_bytes == 0
            || self.max_messages_per_poll == 0
            || self.max_bytes_per_poll == 0
            || self.idle_timeout.is_zero()
        {
            return Err(Error::Invalid("invalid resource limits"));
        }
        Ok(())
    }
    pub(crate) fn valid_id(&self, id: &str) -> bool {
        !id.is_empty() && id.len() <= self.max_id_bytes && !id.chars().any(char::is_control)
    }
}

/// Per-connection read/write and message work; clamped to the configured hard limits.
/// Server acceptance is separately bounded; all zero fields perform no socket work.
#[derive(Clone, Copy, Debug)]
pub struct PollBudget {
    /// Messages read per connection.
    pub max_messages: usize,
    /// Bytes read or written per connection.
    pub max_bytes: usize,
    /// Connections a server accepts.
    pub max_accepts: usize,
}
impl Default for PollBudget {
    fn default() -> Self {
        Self {
            max_messages: 64,
            max_bytes: 256 * 1024,
            max_accepts: 16,
        }
    }
}
impl PollBudget {
    pub(crate) fn capped(self, limits: &Limits) -> Self {
        Self {
            max_messages: self.max_messages.min(limits.max_messages_per_poll),
            max_bytes: self.max_bytes.min(limits.max_bytes_per_poll),
            max_accepts: self.max_accepts.min(limits.max_peers),
        }
    }
}

/// Intent only: the authoritative simulation decides how this affects an entity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputCommand {
    /// Simulation tick the input applies to; must increase per peer.
    pub tick: u64,
    /// Entity the sender wants to move; honoured only if the sender owns it.
    pub entity_id: String,
    /// Movement axes, each finite and in `[-1, 1]`.
    pub movement: [f32; 3],
    /// Application-defined button bits.
    pub buttons: u32,
}
impl InputCommand {
    fn validate(&self, limits: &Limits) -> Result<()> {
        if !limits.valid_id(&self.entity_id)
            || self
                .movement
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 1.0)
        {
            return Err(Error::Invalid(
                "input requires a valid ID and finite movement in [-1, 1]",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub(crate) enum Message {
    Welcome {
        version: u32,
        peer_id: PeerId,
    },
    Heartbeat,
    Input(InputCommand),
    Snapshot(Snapshot),
    /// Generic payload; carried only by binary data frames, never by JSON.
    #[serde(skip)]
    Data(DataFrame),
}

/// One `MessageEndpoint` payload on the TCP protocol.
#[derive(Debug)]
pub(crate) struct DataFrame {
    pub(crate) lane: Lane,
    pub(crate) delivery: Delivery,
    pub(crate) payload: Vec<u8>,
}
