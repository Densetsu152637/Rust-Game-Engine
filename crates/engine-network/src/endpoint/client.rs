//! The TCP [`Client`].
use super::{
    ClientConfig, ClientEvent, EventApi, PROTOCOL_VERSION, Peer, latch, link_message, prepare_peer,
    receive_peer,
};
use crate::{
    ClientSecurity, DataFrame, Delivery, Error, InputCommand, Lane, Limits, LinkEvent, LinkStats,
    Message, MessageEndpoint, PeerId, PollBudget, ReplicationState, Result, SERVER_PEER,
    TransportKind, TransportSecurity, framing::Framed, transport::Transport,
};
use std::net::TcpStream;

enum ClientItem {
    Event(ClientEvent),
    Data(DataFrame),
}
/// TCP client. Like [`Server`](super::Server), the first poll latches one event API and the other poll then
/// returns `Error::Invalid`. Under the legacy API a data frame from the server is a protocol
/// error that disconnects; under the lane API snapshots are still applied to
/// [`Client::state`] but produce no notification. Nothing is retained.
/// The inherent `poll`/`disconnect` methods shadow the trait's: call the trait through a
/// generic `E: MessageEndpoint` or as `MessageEndpoint::poll(&mut client, budget)`.
#[must_use]
pub struct Client {
    security: TransportSecurity,
    peer: Option<Peer>,
    peer_id: Option<PeerId>,
    limits: Limits,
    state: ReplicationState,
    last_sent_tick: Option<u64>,
    api: Option<EventApi>,
}
impl Client {
    /// Connection setup is blocking up to connect_timeout; subsequent work is nonblocking.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for invalid limits or a zero timeout; [`Error::Io`] when the connection
    /// fails.
    pub fn connect(config: ClientConfig) -> Result<Self> {
        config.limits.validate()?;
        if config.connect_timeout.is_zero() {
            return Err(Error::Invalid("zero connect timeout"));
        }
        let stream = TcpStream::connect_timeout(&config.server_addr, config.connect_timeout)?;
        Self::from_stream(stream, config.limits)
    }
    /// Inject an already connected TCP stream (for host-managed connection establishment).
    /// This takes ownership, sets nonblocking mode, and expects this protocol's welcome frame.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for invalid limits; [`Error::Io`] when the socket cannot be configured.
    pub fn from_stream(stream: TcpStream, limits: Limits) -> Result<Self> {
        Self::from_transport(
            Transport::Plain(stream),
            limits,
            TransportSecurity::TrustedLanPlaintext,
        )
    }
    /// TCP connect has a timeout; TLS authentication progresses only through bounded poll calls.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for invalid limits, a zero timeout or a TLS setup failure;
    /// [`Error::Io`] when the connection fails.
    pub fn connect_secure(config: ClientConfig, security: ClientSecurity) -> Result<Self> {
        config.limits.validate()?;
        security.limits.validate()?;
        if config.connect_timeout.is_zero() {
            return Err(Error::Invalid("zero connect timeout"));
        }
        let stream = TcpStream::connect_timeout(&config.server_addr, config.connect_timeout)?;
        Self::from_secure_stream(stream, config.limits, security)
    }
    /// Runs the TLS client over an already connected TCP stream.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for invalid limits or a TLS setup failure; [`Error::Io`] when the
    /// socket cannot be configured.
    pub fn from_secure_stream(
        stream: TcpStream,
        limits: Limits,
        security: ClientSecurity,
    ) -> Result<Self> {
        let connection = rustls::ClientConnection::new(security.config, security.server_name)
            .map_err(|_| Error::Invalid("TLS client setup failed"))?;
        Self::from_transport(
            Transport::tls(stream, connection.into(), security.limits)?,
            limits,
            TransportSecurity::MutualTls13,
        )
    }
    fn from_transport(
        transport: Transport,
        limits: Limits,
        security: TransportSecurity,
    ) -> Result<Self> {
        limits.validate()?;
        transport.configure_socket()?;
        let state = ReplicationState::new(limits.clone())?;
        Ok(Self {
            security,
            peer: Some(Peer::new(Framed::new(transport), false)),
            peer_id: None,
            limits,
            state,
            last_sent_tick: None,
            api: None,
        })
    }
    /// Protection of this connection.
    pub fn security(&self) -> TransportSecurity {
        self.security
    }
    /// The ID the server assigned, once welcomed.
    pub fn peer_id(&self) -> Option<PeerId> {
        self.peer_id
    }
    /// Snapshots received so far.
    pub fn state(&self) -> &ReplicationState {
        &self.state
    }
    /// Whether the welcome arrived and the connection is open.
    pub fn is_connected(&self) -> bool {
        self.peer.is_some() && self.peer_id.is_some()
    }
    /// Drops the connection.
    pub fn disconnect(&mut self) {
        self.peer = None;
        self.peer_id = None;
    }
    /// Queues a keep-alive.
    ///
    /// # Errors
    ///
    /// [`Error::Disconnected`] when not connected; [`Error::QueueFull`] when the queue is full.
    pub fn send_heartbeat(&mut self) -> Result<()> {
        if !self.is_connected() {
            return Err(Error::Disconnected);
        }
        let frame = Framed::<Transport>::encode(&Message::Heartbeat, &self.limits)?;
        self.peer
            .as_mut()
            .ok_or(Error::Disconnected)?
            .connection
            .queue(frame, &self.limits)
    }
    /// Queues one input command.
    ///
    /// # Errors
    ///
    /// [`Error::Disconnected`] when not connected; [`Error::Invalid`] for an invalid command or a
    /// tick that does not increase; [`Error::QueueFull`] when the queue is full.
    pub fn send_input(&mut self, command: InputCommand) -> Result<()> {
        if !self.is_connected() {
            return Err(Error::Disconnected);
        }
        command.validate(&self.limits)?;
        if self.last_sent_tick.is_some_and(|tick| command.tick <= tick) {
            return Err(Error::Invalid("input tick must increase"));
        }
        let tick = command.tick;
        let frame = Framed::<Transport>::encode(&Message::Input(command), &self.limits)?;
        self.peer
            .as_mut()
            .ok_or(Error::Disconnected)?
            .connection
            .queue(frame, &self.limits)?;
        self.last_sent_tick = Some(tick);
        Ok(())
    }
    /// Replication events. Latches the legacy event API (see [`Client`]); a data frame from
    /// the server then disconnects.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when the lane API is latched. Connection failures are events.
    pub fn poll(&mut self, budget: PollBudget) -> Result<Vec<ClientEvent>> {
        latch(&mut self.api, EventApi::Legacy)?;
        Ok(self
            .drain(EventApi::Legacy, budget)
            .into_iter()
            .map(|item| match item {
                ClientItem::Event(event) => event,
                ClientItem::Data(_) => unreachable!("data frames are not drained for Legacy"),
            })
            .collect())
    }
    fn drain(&mut self, api: EventApi, budget: PollBudget) -> Vec<ClientItem> {
        let Some(peer) = &mut self.peer else {
            return Vec::new();
        };
        let budget = budget.capped(&self.limits);
        let messages = match prepare_peer(peer, budget, &self.limits)
            .and_then(|()| receive_peer(peer, budget, &self.limits))
        {
            Ok(messages) => messages,
            Err(error) => {
                self.disconnect();
                return vec![ClientItem::Event(ClientEvent::Disconnected(
                    error.to_string(),
                ))];
            }
        };
        let mut events = Vec::new();
        for message in messages {
            let result = match message {
                Message::Welcome {
                    version: PROTOCOL_VERSION,
                    peer_id,
                } if self.peer_id.is_none() && peer_id != SERVER_PEER => {
                    self.peer_id = Some(peer_id);
                    if self.security == TransportSecurity::MutualTls13 {
                        events.push(ClientItem::Event(ClientEvent::Authenticated(peer_id)));
                    }
                    events.push(ClientItem::Event(ClientEvent::Connected(peer_id)));
                    Ok(())
                }
                Message::Snapshot(snapshot) if self.peer_id.is_some() => {
                    let tick = snapshot.tick;
                    self.state.apply(snapshot).map(|()| {
                        if api == EventApi::Legacy {
                            events.push(ClientItem::Event(ClientEvent::Snapshot(tick)));
                        }
                    })
                }
                Message::Data(frame) if self.peer_id.is_some() && api == EventApi::Lanes => {
                    events.push(ClientItem::Data(frame));
                    Ok(())
                }
                _ => Err(Error::Protocol("unexpected server message or version")),
            };
            if let Err(error) = result {
                self.disconnect();
                events.push(ClientItem::Event(ClientEvent::Disconnected(
                    error.to_string(),
                )));
                break;
            }
        }
        events
    }
}

/// The client's only peer is [`SERVER_PEER`]. Unlike the server, a client reports
/// `Disconnected` even when the connection fails before `Connected`.
impl MessageEndpoint for Client {
    fn transport(&self) -> TransportKind {
        TransportKind::Tcp
    }
    fn security(&self) -> TransportSecurity {
        self.security
    }
    fn connected_peers(&self) -> Vec<PeerId> {
        if self.is_connected() {
            vec![SERVER_PEER]
        } else {
            Vec::new()
        }
    }
    fn max_payload(&self, peer: PeerId, _: Delivery) -> Option<usize> {
        (peer == SERVER_PEER && self.is_connected())
            .then(|| Framed::<Transport>::max_data_payload(&self.limits))
    }
    fn send(&mut self, peer: PeerId, lane: Lane, delivery: Delivery, payload: &[u8]) -> Result<()> {
        let frame = Framed::<Transport>::encode_data(lane, delivery, payload, &self.limits)?;
        if peer != SERVER_PEER || !self.is_connected() {
            return Err(Error::Invalid("unknown or unadmitted peer"));
        }
        self.peer
            .as_mut()
            .ok_or(Error::Disconnected)?
            .queue_data(frame, delivery, &self.limits)
    }
    /// Lane payloads and lifecycle events. Latches the lane event API (see [`Client`]);
    /// snapshots are still applied to [`Client::state`] without a notification.
    fn poll(&mut self, budget: PollBudget) -> Result<Vec<LinkEvent>> {
        latch(&mut self.api, EventApi::Lanes)?;
        let mut events = Vec::new();
        for item in self.drain(EventApi::Lanes, budget) {
            match item {
                ClientItem::Event(ClientEvent::Authenticated(_)) => {
                    events.push(LinkEvent::Authenticated(SERVER_PEER));
                }
                ClientItem::Event(ClientEvent::Connected(_)) => {
                    events.push(LinkEvent::Connected(SERVER_PEER));
                }
                ClientItem::Event(ClientEvent::Disconnected(reason)) => {
                    events.push(LinkEvent::Disconnected {
                        peer: SERVER_PEER,
                        reason,
                    });
                }
                ClientItem::Event(ClientEvent::Snapshot(_)) => {
                    unreachable!("snapshot notifications are not drained for Lanes")
                }
                ClientItem::Data(frame) => events.push(link_message(SERVER_PEER, frame)),
            }
        }
        Ok(events)
    }
    fn stats(&self, peer: PeerId) -> Option<LinkStats> {
        if peer != SERVER_PEER || !self.is_connected() {
            return None;
        }
        self.peer.as_ref().map(Peer::link_stats)
    }
    fn disconnect(&mut self, peer: PeerId) -> bool {
        let existed = peer == SERVER_PEER && self.peer.is_some();
        if existed {
            Client::disconnect(self);
        }
        existed
    }
}
