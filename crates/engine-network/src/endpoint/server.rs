//! The TCP [`Server`]: accepting, admitting and draining peers.
use super::{
    EventApi, PROTOCOL_VERSION, Peer, ServerConfig, ServerEvent, latch, link_message, prepare_peer,
    receive_peer,
};
use crate::{
    DataFrame, Delivery, Error, InputCommand, Lane, Limits, LinkEvent, LinkStats, Message,
    MessageEndpoint, PeerId, PollBudget, Result, ServerSecurity, Snapshot, TransportKind,
    TransportSecurity, framing::Framed, transport::Transport,
};
use std::{
    collections::BTreeMap,
    io,
    net::{SocketAddr, TcpListener},
    time::Instant,
};

/// Output of the socket drain behind [`Server::poll`] and [`MessageEndpoint::poll`].
enum ServerItem {
    Authenticated(PeerId),
    Connected(PeerId),
    /// `Input`/`InputRejected`; drained only for the legacy event API.
    Legacy(ServerEvent),
    /// Drained only for the lane event API.
    Data(PeerId, DataFrame),
    Lost {
        peer_id: PeerId,
        reason: String,
        admitted: bool,
    },
}

/// TCP server. Drive it through one event API: [`Server::poll`] (replication events) or
/// [`MessageEndpoint::poll`] (lane payloads). The first poll latches the API and the other poll
/// then returns `Error::Invalid`. A client message the latched API cannot represent (a data
/// frame under the legacy API, an `Input` under the lane API) is a protocol error that
/// disconnects the peer with "unexpected client message"; nothing is retained.
#[must_use]
pub struct Server {
    security: Option<ServerSecurity>,
    listener: TcpListener,
    limits: Limits,
    peers: BTreeMap<PeerId, Peer>,
    owners: BTreeMap<String, PeerId>,
    next_peer: PeerId,
    last_snapshot_tick: Option<u64>,
    api: Option<EventApi>,
}
impl Server {
    /// Listens for plaintext trusted-LAN connections.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for invalid limits; [`Error::Io`] when the listener cannot be set up.
    pub fn bind(config: ServerConfig) -> Result<Self> {
        config.limits.validate()?;
        let listener = TcpListener::bind(config.bind_addr)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            security: None,
            listener,
            limits: config.limits,
            peers: BTreeMap::new(),
            owners: BTreeMap::new(),
            next_peer: 1,
            last_snapshot_tick: None,
            api: None,
        })
    }
    /// TLS 1.3 + mandatory client certificate and application authorization. No plaintext fallback.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for invalid limits; [`Error::Io`] when the listener cannot be set up.
    pub fn bind_secure(config: ServerConfig, security: ServerSecurity) -> Result<Self> {
        security.limits.validate()?;
        let mut server = Self::bind(config)?;
        server.security = Some(security);
        Ok(server)
    }
    /// Protection of the connections this server accepts.
    pub fn security(&self) -> TransportSecurity {
        if self.security.is_some() {
            TransportSecurity::MutualTls13
        } else {
            TransportSecurity::TrustedLanPlaintext
        }
    }
    /// Connections that are not yet authenticated.
    pub fn pending_peers(&self) -> usize {
        self.peers.values().filter(|peer| !peer.admitted).count()
    }
    /// The listening address.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when the socket cannot report it.
    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.listener.local_addr()?)
    }
    /// Admitted peers.
    pub fn peer_ids(&self) -> impl Iterator<Item = PeerId> + '_ {
        self.peers
            .iter()
            .filter(|(_, peer)| peer.admitted)
            .map(|(&id, _)| id)
    }
    /// Server-only authorization map; assigning ownership does not spawn an entity.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for an unadmitted peer, an invalid ID or a full ownership map.
    pub fn assign_owner(&mut self, entity_id: impl Into<String>, peer_id: PeerId) -> Result<()> {
        let entity_id = entity_id.into();
        if !self.limits.valid_id(&entity_id)
            || !self.peers.get(&peer_id).is_some_and(|peer| peer.admitted)
        {
            return Err(Error::Invalid("unknown peer or invalid entity ID"));
        }
        if !self.owners.contains_key(&entity_id) && self.owners.len() >= self.limits.max_entities {
            return Err(Error::Invalid("ownership cap exceeded"));
        }
        self.owners.insert(entity_id, peer_id);
        Ok(())
    }
    /// Removes the ownership grant of `entity_id`, if any.
    pub fn revoke_owner(&mut self, entity_id: &str) {
        self.owners.remove(entity_id);
    }
    /// Explicitly remove a slow/unwanted peer and all ownership grants. Returns whether it existed.
    /// The endpoint retains nothing received from a removed peer.
    pub fn disconnect(&mut self, peer_id: PeerId) -> bool {
        self.owners.retain(|_, owner| *owner != peer_id);
        self.peers.remove(&peer_id).is_some()
    }
    /// Queues atomically for every current peer. QueueFull changes neither queues nor tick.
    /// The caller may poll to drain queues or disconnect a slow peer before retrying.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for an invalid or oversized snapshot or a tick that does not increase;
    /// [`Error::QueueFull`] when a peer's queue has no room.
    pub fn publish_snapshot(&mut self, snapshot: Snapshot) -> Result<()> {
        snapshot.validate(&self.limits)?;
        if self
            .last_snapshot_tick
            .is_some_and(|tick| snapshot.tick <= tick)
        {
            return Err(Error::Invalid("snapshot tick must increase"));
        }
        let tick = snapshot.tick;
        let frame = Framed::<Transport>::encode(&Message::Snapshot(snapshot), &self.limits)?;
        if self
            .peers
            .values()
            .any(|peer| peer.admitted && !peer.connection.can_queue(&frame, &self.limits))
        {
            return Err(Error::QueueFull);
        }
        for peer in self.peers.values_mut().filter(|peer| peer.admitted) {
            peer.connection.queue(frame.clone(), &self.limits)?;
        }
        self.last_snapshot_tick = Some(tick);
        Ok(())
    }
    /// Replication events. Latches the legacy event API (see [`Server`]); a data frame from a
    /// client then disconnects it.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when the lane API is latched or setup of an accepted connection is
    /// impossible; [`Error::Io`] when accepting fails.
    pub fn poll(&mut self, budget: PollBudget) -> Result<Vec<ServerEvent>> {
        latch(&mut self.api, EventApi::Legacy)?;
        let items = self.drain(EventApi::Legacy, budget)?;
        Ok(items
            .into_iter()
            .map(|item| match item {
                ServerItem::Authenticated(peer_id) => ServerEvent::Authenticated(peer_id),
                ServerItem::Connected(peer_id) => ServerEvent::Connected(peer_id),
                ServerItem::Legacy(event) => event,
                ServerItem::Data(..) => unreachable!("data frames are not drained for Legacy"),
                ServerItem::Lost {
                    peer_id, reason, ..
                } => ServerEvent::Disconnected { peer_id, reason },
            })
            .collect())
    }
    /// Accepts up to `max_accepts` connections; those over `max_peers` are closed at once.
    fn accept_pending(&mut self, max_accepts: usize, events: &mut Vec<ServerItem>) -> Result<()> {
        for _ in 0..max_accepts {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if self.peers.len() >= self.limits.max_peers {
                        continue;
                    }
                    stream.set_nonblocking(true)?;
                    stream.set_nodelay(true)?;
                    let peer_id = self.next_peer;
                    self.next_peer = self
                        .next_peer
                        .checked_add(1)
                        .ok_or(Error::Invalid("peer IDs exhausted"))?;
                    let transport = if let Some(security) = &self.security {
                        Transport::tls(
                            stream,
                            rustls::ServerConnection::new(security.config.clone())
                                .map_err(|_| Error::Invalid("TLS server setup failed"))?
                                .into(),
                            security.limits.clone(),
                        )?
                    } else {
                        Transport::Plain(stream)
                    };
                    let mut connection = Framed::new(transport);
                    let admitted = self.security.is_none();
                    if admitted {
                        queue_welcome(&mut connection, peer_id, &self.limits)?;
                    }
                    self.peers.insert(peer_id, Peer::new(connection, admitted));
                    if admitted {
                        events.push(ServerItem::Connected(peer_id));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
    fn drain(&mut self, api: EventApi, budget: PollBudget) -> Result<Vec<ServerItem>> {
        let budget = budget.capped(&self.limits);
        let mut events = Vec::new();
        self.accept_pending(budget.max_accepts, &mut events)?;
        let mut disconnected = Vec::new();
        for (&peer_id, peer) in &mut self.peers {
            let result = prepare_peer(peer, budget, &self.limits).and_then(|()| {
                if !peer.admitted {
                    let security = self.security.as_ref();
                    if !admit_peer(peer, peer_id, security, &self.limits)? {
                        return Ok(Vec::new());
                    }
                    events.push(ServerItem::Authenticated(peer_id));
                    events.push(ServerItem::Connected(peer_id));
                }
                receive_peer(peer, budget, &self.limits)
            });
            match result {
                Err(error) => disconnected.push((peer_id, error.to_string())),
                Ok(messages) => {
                    for message in messages {
                        let command = match message {
                            Message::Heartbeat => continue,
                            Message::Data(frame) if api == EventApi::Lanes => {
                                events.push(ServerItem::Data(peer_id, frame));
                                continue;
                            }
                            Message::Input(command) if api == EventApi::Legacy => command,
                            _ => {
                                disconnected.push((peer_id, "unexpected client message".into()));
                                break;
                            }
                        };
                        if command.validate(&self.limits).is_err() {
                            disconnected.push((peer_id, "invalid input command".into()));
                            break;
                        }
                        let owner = self.owners.get(&command.entity_id).copied();
                        let max_tick = self
                            .last_snapshot_tick
                            .unwrap_or(0)
                            .saturating_add(self.limits.max_input_tick_lead);
                        let event = input_event(peer, peer_id, command, owner, max_tick);
                        events.push(ServerItem::Legacy(event));
                    }
                }
            }
        }
        for (peer_id, reason) in disconnected {
            let admitted = self.peers.get(&peer_id).is_some_and(|peer| peer.admitted);
            self.disconnect(peer_id);
            events.push(ServerItem::Lost {
                peer_id,
                reason,
                admitted,
            });
        }
        Ok(events)
    }
}

/// TCP carries every lane and delivery reliably and in send order on one stream, so lanes share
/// head-of-line blocking. Unreliable payloads that meet a full queue are discarded and counted;
/// reliable ones return `QueueFull`. `Disconnected` is reported only for admitted peers.
impl MessageEndpoint for Server {
    fn transport(&self) -> TransportKind {
        TransportKind::Tcp
    }
    fn security(&self) -> TransportSecurity {
        Server::security(self)
    }
    fn connected_peers(&self) -> Vec<PeerId> {
        self.peer_ids().collect()
    }
    fn max_payload(&self, peer: PeerId, _: Delivery) -> Option<usize> {
        self.peers
            .get(&peer)
            .filter(|peer| peer.admitted)
            .map(|_| Framed::<Transport>::max_data_payload(&self.limits))
    }
    fn send(&mut self, peer: PeerId, lane: Lane, delivery: Delivery, payload: &[u8]) -> Result<()> {
        let frame = Framed::<Transport>::encode_data(lane, delivery, payload, &self.limits)?;
        self.peers
            .get_mut(&peer)
            .filter(|peer| peer.admitted)
            .ok_or(Error::Invalid("unknown or unadmitted peer"))?
            .queue_data(frame, delivery, &self.limits)
    }
    /// Lane payloads and lifecycle events. Latches the lane event API (see [`Server`]); an
    /// `Input` command from a client then disconnects it.
    fn poll(&mut self, budget: PollBudget) -> Result<Vec<LinkEvent>> {
        latch(&mut self.api, EventApi::Lanes)?;
        let mut events = Vec::new();
        for item in self.drain(EventApi::Lanes, budget)? {
            match item {
                ServerItem::Authenticated(peer_id) => {
                    events.push(LinkEvent::Authenticated(peer_id));
                }
                ServerItem::Connected(peer_id) => events.push(LinkEvent::Connected(peer_id)),
                ServerItem::Legacy(_) => unreachable!("input is not drained for Lanes"),
                ServerItem::Data(peer_id, frame) => events.push(link_message(peer_id, frame)),
                ServerItem::Lost {
                    peer_id,
                    reason,
                    admitted: true,
                } => events.push(LinkEvent::Disconnected {
                    peer: peer_id,
                    reason,
                }),
                ServerItem::Lost { .. } => {}
            }
        }
        Ok(events)
    }
    fn stats(&self, peer: PeerId) -> Option<LinkStats> {
        self.peers
            .get(&peer)
            .filter(|peer| peer.admitted)
            .map(Peer::link_stats)
    }
    fn disconnect(&mut self, peer: PeerId) -> bool {
        Server::disconnect(self, peer)
    }
}
fn queue_welcome(
    connection: &mut Framed<Transport>,
    peer_id: PeerId,
    limits: &Limits,
) -> Result<()> {
    connection.queue(
        Framed::<Transport>::encode(
            &Message::Welcome {
                version: PROTOCOL_VERSION,
                peer_id,
            },
            limits,
        )?,
        limits,
    )
}
/// Runs the admission policy of a pending peer whose TLS handshake finished and queues its
/// welcome; `false` while the handshake is still in progress.
fn admit_peer(
    peer: &mut Peer,
    peer_id: PeerId,
    security: Option<&ServerSecurity>,
    limits: &Limits,
) -> Result<bool> {
    if !peer.connection.transport_mut().ready() {
        return Ok(false);
    }
    let security = security.ok_or(Error::Protocol("missing authorization policy"))?;
    let chain = peer
        .connection
        .transport_mut()
        .certificates()
        .filter(|chain| !chain.is_empty())
        .ok_or(Error::Protocol("missing client identity"))?;
    if !(security.authorize)(peer_id, chain) {
        return Err(Error::Protocol("client identity unauthorized"));
    }
    peer.admitted = true;
    peer.last_message = Instant::now();
    queue_welcome(&mut peer.connection, peer_id, limits)?;
    Ok(true)
}
/// Applies ownership and tick rules to a validated command.
fn input_event(
    peer: &mut Peer,
    peer_id: PeerId,
    command: InputCommand,
    owner: Option<PeerId>,
    max_tick: u64,
) -> ServerEvent {
    let reason = if owner != Some(peer_id) {
        Some("entity is not owned by peer")
    } else if peer
        .last_input_tick
        .is_some_and(|tick| command.tick <= tick)
    {
        Some("input tick must increase")
    } else if command.tick > max_tick {
        Some("input tick exceeds allowed lead")
    } else {
        None
    };
    if let Some(reason) = reason {
        ServerEvent::InputRejected { peer_id, reason }
    } else {
        peer.last_input_tick = Some(command.tick);
        ServerEvent::Input { peer_id, command }
    }
}
