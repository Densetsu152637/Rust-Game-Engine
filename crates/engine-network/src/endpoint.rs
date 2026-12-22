use crate::{
    DataFrame, Delivery, Error, InputCommand, Limits, LinkEvent, LinkStats, Message, PeerId,
    PollBudget, Result, framing::Framed, transport::Transport,
};
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

mod client;
mod server;

pub use client::Client;
pub use server::Server;

/// TCP wire version announced by the server welcome. Version 2 added binary data frames for
/// [`MessageEndpoint`](crate::MessageEndpoint) payloads; endpoints accept only their own version, so a version-1 peer
/// fails closed against a version-2 peer instead of misparsing data frames.
pub const PROTOCOL_VERSION: u32 = 2;

/// Listen address and resource limits of a [`Server`].
#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Address to listen on; the default is an ephemeral loopback port.
    pub bind_addr: SocketAddr,
    /// Caps applied to every connection.
    pub limits: Limits,
}
impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            limits: Limits::default(),
        }
    }
}
/// Server address and resource limits of a [`Client`].
#[derive(Clone, Debug)]
pub struct ClientConfig {
    /// Address to connect to.
    pub server_addr: SocketAddr,
    /// Longest the blocking TCP connect may take; must not be zero.
    pub connect_timeout: Duration,
    /// Caps applied to the connection.
    pub limits: Limits,
}
impl ClientConfig {
    /// Default limits and a three-second connect timeout.
    pub fn new(server_addr: SocketAddr) -> Self {
        Self {
            server_addr,
            connect_timeout: Duration::from_secs(3),
            limits: Limits::default(),
        }
    }
}

/// Event returned by [`Server::poll`].
#[derive(Debug)]
pub enum ServerEvent {
    /// TLS verification and the admission policy passed.
    Authenticated(PeerId),
    /// The peer is admitted.
    Connected(PeerId),
    /// The peer was dropped.
    Disconnected {
        /// The peer that went away.
        peer_id: PeerId,
        /// Human-readable cause without secrets.
        reason: String,
    },
    /// A valid input for an entity the peer owns.
    Input {
        /// Sender.
        peer_id: PeerId,
        /// The accepted input.
        command: InputCommand,
    },
    /// A well-formed input the server refused.
    InputRejected {
        /// Sender.
        peer_id: PeerId,
        /// Why it was refused.
        reason: &'static str,
    },
}
/// Event returned by [`Client::poll`].
#[derive(Debug)]
pub enum ClientEvent {
    /// The TLS link is verified; carries the assigned peer ID.
    Authenticated(PeerId),
    /// The server's welcome arrived; carries the assigned peer ID.
    Connected(PeerId),
    /// A snapshot with this tick was applied to [`Client::state`].
    Snapshot(u64),
    /// The connection ended; carries a cause without secrets.
    Disconnected(String),
}

struct Peer {
    connection: Framed<Transport>,
    admitted: bool,
    last_message: Instant,
    last_input_tick: Option<u64>,
    dropped_unreliable: u64,
}
impl Peer {
    fn new(connection: Framed<Transport>, admitted: bool) -> Self {
        Self {
            connection,
            admitted,
            last_message: Instant::now(),
            last_input_tick: None,
            dropped_unreliable: 0,
        }
    }
    fn queue_data(&mut self, frame: Vec<u8>, delivery: Delivery, limits: &Limits) -> Result<()> {
        match self.connection.queue(frame, limits) {
            Err(Error::QueueFull) if !delivery.is_reliable() => {
                self.dropped_unreliable += 1;
                Ok(())
            }
            result => result,
        }
    }
    fn link_stats(&self) -> LinkStats {
        let stats = self.connection.stats();
        LinkStats {
            sent_bytes: stats.sent_bytes,
            received_bytes: stats.received_bytes,
            sent_packets: stats.sent_frames,
            received_packets: stats.received_frames,
            dropped_unreliable: self.dropped_unreliable,
            queued_bytes: self.connection.queued_bytes() as u64,
            ..LinkStats::default()
        }
    }
}

/// The event API an endpoint is driven through. The first poll call latches it; nothing is
/// ever retained for the other API, so a peer cannot park items in memory or pin its slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventApi {
    /// Inherent `Server::poll`/`Client::poll` (replication events).
    Legacy,
    /// [`MessageEndpoint::poll`] (lane payloads).
    Lanes,
}
fn latch(slot: &mut Option<EventApi>, api: EventApi) -> Result<()> {
    if *slot.get_or_insert(api) == api {
        Ok(())
    } else {
        Err(Error::Invalid(
            "endpoint event API is latched to the other poll",
        ))
    }
}

fn link_message(peer: PeerId, frame: DataFrame) -> LinkEvent {
    LinkEvent::Message {
        peer,
        lane: frame.lane,
        delivery: frame.delivery,
        payload: frame.payload,
    }
}
fn prepare_peer(peer: &mut Peer, budget: PollBudget, limits: &Limits) -> Result<()> {
    // No peer is exempt: every poll reads every peer, so silence past the deadline is idleness.
    if peer.last_message.elapsed() >= limits.idle_timeout {
        return Err(Error::Protocol("idle timeout"));
    }
    peer.connection.transport_mut().pump(budget.max_bytes)?;
    Ok(())
}
fn receive_peer(peer: &mut Peer, budget: PollBudget, limits: &Limits) -> Result<Vec<Message>> {
    if !peer.connection.transport_mut().ready() {
        return Ok(Vec::new());
    }
    peer.connection.flush(budget.max_bytes)?;
    let messages = peer.connection.receive(budget, limits)?;
    peer.connection
        .transport_mut()
        .charge_messages(messages.len())?;
    if !messages.is_empty() {
        peer.last_message = Instant::now();
    }
    Ok(messages)
}
