//! Authoritative replication server: entity state, per-peer delta streams, interest management,
//! budgeted packet building and validated client RPCs. Sans-IO and deterministic.
mod build;
mod peer;
mod rpc;
mod world;

use crate::NetId;
use crate::error::{ReplicationError, Result};
use crate::limits::{ReplicationLimits, ServerConfig};
use crate::packet::{KIND_ACK, KIND_RPC, MIN_PAYLOAD, OutPacket, read_calls, read_common};
use crate::registry::{ComponentId, PropertyId, ReplicationRegistry, RpcId};
use crate::telemetry::{PeerTelemetry, RpcRejectReason, ServerTelemetry};
use crate::value::Value;
use crate::wire::{Reader, varint_len};
use engine_network::PeerId;
use peer::{PeerState, Phase};
use std::collections::VecDeque;
use std::sync::Arc;
use world::{Entity, EntityComp, PropState, World};

pub use world::EntityRelevance;

fn event_peer(event: &ServerEvent) -> PeerId {
    match event {
        ServerEvent::RpcReceived { peer, .. } | ServerEvent::RpcRejected { peer, .. } => *peer,
    }
}

/// Result of a custom relevancy callback for one `(peer, entity)` pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Relevance {
    /// Use the entity's built-in rule (always / spatial / owner-only).
    Default,
    /// The entity is not relevant to this peer.
    Hidden,
    /// The entity is relevant with this priority scale (> 0), regardless of position.
    Visible(f32),
}

/// Read-only description of an entity handed to the relevancy callback.
pub struct EntityView<'a> {
    /// Identity of the entity.
    pub id: NetId,
    /// Owning peer.
    pub owner: Option<PeerId>,
    /// Server-side position used for relevancy.
    pub position: Option<[f32; 3]>,
    /// Host-defined tag (team, layer, ...) set with `EntityInit::tag`/`set_tag`.
    pub tag: u32,
    /// Center of the peer's view, if one was set.
    pub peer_position: Option<[f32; 3]>,
    /// Distance from the peer's view center, when both positions are known.
    pub distance: Option<f32>,
    comps: &'a [EntityComp],
}

impl EntityView<'_> {
    /// True when the entity has the component.
    pub fn has_component(&self, id: ComponentId) -> bool {
        self.comps.iter().any(|c| c.id == id)
    }
}

/// Native relevancy hook. Called for every live entity and peer while installed, so keep it
/// cheap and deterministic.
pub type RelevanceFn = Box<dyn Fn(PeerId, &EntityView<'_>) -> Relevance + Send + Sync>;

/// Recipients of a server-to-client RPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RpcTarget {
    /// One peer.
    Peer(PeerId),
    /// The owner of the target entity.
    Owner,
    /// Every peer that currently has the target entity (spawn acknowledged).
    Relevant,
}

/// Outcome of a client-to-server call that reached the server.
#[derive(Clone, Debug, PartialEq)]
pub enum ServerEvent {
    /// A call passed direction, rate, target, ownership and argument validation.
    RpcReceived {
        /// Peer that called.
        peer: PeerId,
        /// Which RPC.
        rpc: RpcId,
        /// Target entity, for entity RPCs.
        entity: Option<NetId>,
        /// Decoded arguments in definition order.
        args: Vec<Value>,
    },
    /// A call failed validation. The peer stays connected; repeated rejections are the host's
    /// signal to throttle or kick. At most a quarter of the peer's event share holds
    /// rejections between drains; later ones are only counted (`rpc_rejected`,
    /// `rpc_rejections_coalesced`).
    RpcRejected {
        /// Peer that called.
        peer: PeerId,
        /// Which RPC, when the id is known.
        rpc: Option<RpcId>,
        /// Target entity named by the call.
        entity: Option<NetId>,
        /// Why the call was refused.
        reason: RpcRejectReason,
    },
}

/// Initial description of a replicated entity.
#[derive(Clone, Debug, Default)]
#[must_use]
pub struct EntityInit {
    /// Owning peer.
    pub owner: Option<PeerId>,
    /// Position used for relevancy.
    pub position: Option<[f32; 3]>,
    /// `None` infers `Spatial` when a position is given and `Always` otherwise.
    pub relevance: Option<EntityRelevance>,
    /// Host-defined tag (team, layer, ...) shown to the relevancy callback.
    pub tag: u32,
    /// Components with one value per property, in registry order. The set is fixed for the
    /// entity's lifetime.
    pub components: Vec<(ComponentId, Vec<Value>)>,
}

impl EntityInit {
    /// Creates an empty description.
    pub fn new() -> Self {
        Self::default()
    }
    /// Sets the owning peer.
    pub fn owner(mut self, peer: PeerId) -> Self {
        self.owner = Some(peer);
        self
    }
    /// Sets the position.
    pub fn at(mut self, position: [f32; 3]) -> Self {
        self.position = Some(position);
        self
    }
    /// Sets the relevancy rule.
    pub fn relevance(mut self, relevance: EntityRelevance) -> Self {
        self.relevance = Some(relevance);
        self
    }
    /// Sets the host-defined tag.
    pub fn tag(mut self, tag: u32) -> Self {
        self.tag = tag;
        self
    }
    /// Adds a component with its property values.
    pub fn component(mut self, id: ComponentId, values: Vec<Value>) -> Self {
        self.components.push((id, values));
        self
    }
}

/// Authoritative replication state for every peer.
///
/// # Examples
///
/// ```
/// use engine_net_replication::{
///     ComponentDef, EntityInit, ReplicationClient, ReplicationError, ReplicationLimits,
///     ReplicationRegistry, ReplicationServer, ServerConfig, Value, ValueSpec,
/// };
/// use std::sync::Arc;
///
/// # fn main() -> engine_net_replication::Result<()> {
/// let registry = Arc::new(
///     ReplicationRegistry::builder()
///         .component(ComponentDef::new("Health").property("points", ValueSpec::u16()))
///         .build()?,
/// );
/// let health = registry
///     .component_id("Health")
///     .ok_or(ReplicationError::Invalid("unknown component id"))?;
/// let limits = ReplicationLimits::default();
/// let mut server =
///     ReplicationServer::new(registry.clone(), limits.clone(), ServerConfig::default())?;
/// let mut client = ReplicationClient::new(registry, limits)?;
/// server.add_peer(1)?;
/// let id = server.spawn(EntityInit::new().component(health, vec![Value::U16(100)]))?;
/// for packet in server.build(1, 1, 4096, 1100)? {
///     client.receive(&packet.bytes)?;
/// }
/// assert!(client.entity(id).is_some());
/// if let Some(ack) = client.build_ack() {
///     server.receive(1, &ack.bytes)?;
/// }
/// assert!(server.is_live_for(1, id));
/// # Ok(())
/// # }
/// ```
pub struct ReplicationServer {
    registry: Arc<ReplicationRegistry>,
    limits: ReplicationLimits,
    cfg: ServerConfig,
    fingerprint: u32,
    min_interval: Vec<u32>,
    world: World,
    peers: std::collections::BTreeMap<PeerId, PeerState>,
    callback: Option<RelevanceFn>,
    events: VecDeque<ServerEvent>,
    tick: u32,
    scratch: Vec<u8>,
}

impl ReplicationServer {
    /// Creates a server without entities or peers.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::Invalid`] when the limits or the configuration are invalid.
    pub fn new(
        registry: Arc<ReplicationRegistry>,
        limits: ReplicationLimits,
        cfg: ServerConfig,
    ) -> Result<Self> {
        limits.validate()?;
        cfg.validate()?;
        let min_interval = registry
            .components()
            .iter()
            .map(|c| {
                c.max_update_hz.map_or(0, |hz| {
                    ((cfg.tick_rate_hz as f32 / hz).ceil() as u32).max(1)
                })
            })
            .collect();
        Ok(Self {
            fingerprint: registry.fingerprint(),
            world: World::new(limits.max_entities, cfg.grid_cell_size),
            registry,
            limits,
            cfg,
            min_interval,
            peers: Default::default(),
            callback: None,
            events: VecDeque::new(),
            tick: 0,
            scratch: Vec::new(),
        })
    }

    /// The shared schema.
    pub fn registry(&self) -> &Arc<ReplicationRegistry> {
        &self.registry
    }
    /// Schema hash to compare in the session handshake.
    pub fn schema_hash(&self) -> u64 {
        self.registry.schema_hash()
    }
    /// The resource limits in use.
    pub fn limits(&self) -> &ReplicationLimits {
        &self.limits
    }

    // ------------------------------------------------------------------ authoritative state

    /// Creates an entity and returns its `NetId`. Nothing is sent until a peer finds it
    /// relevant during `build`.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::UnknownPeer`] for an unknown owner, [`ReplicationError::Limit`]
    /// when an entity limit is exceeded and [`ReplicationError::Invalid`] for an inconsistent
    /// description.
    pub fn spawn(&mut self, init: EntityInit) -> Result<NetId> {
        let EntityInit {
            owner,
            position,
            relevance,
            tag,
            mut components,
        } = init;
        if let Some(p) = position {
            self.check_position(p)?;
        }
        if let Some(o) = owner
            && !self.peers.contains_key(&o)
        {
            return Err(ReplicationError::UnknownPeer(o));
        }
        let mode = relevance.unwrap_or(if position.is_some() {
            EntityRelevance::Spatial
        } else {
            EntityRelevance::Always
        });
        match mode {
            EntityRelevance::Spatial if position.is_none() => {
                return Err(ReplicationError::Invalid("spatial entity needs a position"));
            }
            EntityRelevance::OwnerOnly if owner.is_none() => {
                return Err(ReplicationError::Invalid(
                    "owner-only entity needs an owner",
                ));
            }
            _ => {}
        }
        components.sort_by_key(|(id, _)| *id);
        if components.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err(ReplicationError::Invalid("duplicate component on entity"));
        }
        let mut comps = Vec::with_capacity(components.len());
        let mut props: Vec<PropState> = Vec::new();
        let (mut size_owner, mut size_other) = (0usize, 0usize);
        let mut owner_conditioned = false;
        for (id, values) in &components {
            let def = self
                .registry
                .component(*id)
                .ok_or(ReplicationError::Invalid("unknown component id"))?;
            if values.len() != def.properties.len() {
                return Err(ReplicationError::Invalid(
                    "component needs one value per property",
                ));
            }
            let start = props.len();
            let mut bytes_total = varint_len(u64::from(id.0));
            for (pdef, value) in def.properties.iter().zip(values) {
                let mut bytes = Vec::new();
                pdef.spec.encode(value, &mut bytes)?;
                bytes_total += bytes.len();
                props.push(PropState { bytes, ver: 1 });
            }
            if props.len() > self.limits.max_props_per_entity {
                return Err(ReplicationError::Limit("too many properties on one entity"));
            }
            if def.condition.visible_to(true) {
                size_owner += bytes_total;
            }
            if def.condition.visible_to(false) {
                size_other += bytes_total;
            }
            owner_conditioned |= def.condition.owner_dependent();
            comps.push(EntityComp {
                id: *id,
                start,
                len: def.properties.len(),
            });
        }
        if 16 + size_owner.max(size_other) > self.limits.max_entity_bytes {
            return Err(ReplicationError::Limit(
                "entity state above max_entity_bytes",
            ));
        }
        let id = self.world.allocate()?;
        self.world.insert(Entity {
            id,
            owner,
            mode,
            position,
            tag,
            comps,
            props,
            cell: None,
            owner_conditioned,
            size_owner,
            size_other,
        });
        Ok(id)
    }

    /// Removes an entity. Peers that know it receive a despawn on their next `build`; the
    /// `NetId` index is reused only later and with a new generation.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::UnknownEntity`] when the entity does not exist.
    pub fn despawn(&mut self, id: NetId) -> Result<()> {
        self.world
            .remove(id)
            .map(|_| ())
            .ok_or(ReplicationError::UnknownEntity(id))
    }

    /// True while the entity exists.
    pub fn contains(&self, id: NetId) -> bool {
        self.world.entity(id).is_some()
    }

    /// Number of live entities.
    pub fn entity_count(&self) -> usize {
        self.world.len()
    }

    /// Updates one property. Returns whether the quantized value changed; unchanged values
    /// cost nothing on the wire.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::UnknownEntity`] for a missing entity,
    /// [`ReplicationError::Invalid`] for an unknown slot or a bad value and
    /// [`ReplicationError::Limit`] when the entity would grow past its byte limit.
    pub fn set_property(
        &mut self,
        id: NetId,
        component: ComponentId,
        property: PropertyId,
        value: &Value,
    ) -> Result<bool> {
        let def = self
            .registry
            .component(component)
            .ok_or(ReplicationError::Invalid("unknown component id"))?;
        let pdef = def
            .properties
            .get(usize::from(property.0))
            .ok_or(ReplicationError::Invalid("unknown property id"))?;
        self.scratch.clear();
        pdef.spec.encode(value, &mut self.scratch)?;
        let owner_sees = def.condition.visible_to(true);
        let other_sees = def.condition.visible_to(false);
        let max = self.limits.max_entity_bytes;
        let e = self
            .world
            .entity_mut(id)
            .ok_or(ReplicationError::UnknownEntity(id))?;
        let ec = e
            .comps
            .iter()
            .find(|c| c.id == component)
            .ok_or(ReplicationError::Invalid("entity lacks this component"))?;
        let slot = ec.start + usize::from(property.0);
        let prop = &mut e.props[slot];
        if prop.bytes == self.scratch {
            return Ok(false);
        }
        let (old, new) = (prop.bytes.len(), self.scratch.len());
        let grow = |size: usize| size + new - old;
        if (owner_sees && 16 + grow(e.size_owner) > max)
            || (other_sees && 16 + grow(e.size_other) > max)
        {
            return Err(ReplicationError::Limit(
                "entity state above max_entity_bytes",
            ));
        }
        if owner_sees {
            e.size_owner = grow(e.size_owner);
        }
        if other_sees {
            e.size_other = grow(e.size_other);
        }
        let prop = &mut e.props[slot];
        prop.bytes.clear();
        prop.bytes.extend_from_slice(&self.scratch);
        prop.ver = prop.ver.wrapping_add(1).max(1);
        Ok(true)
    }

    /// Reads back the authoritative (quantized) value, which is what clients converge to.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::UnknownEntity`] for a missing entity,
    /// [`ReplicationError::Invalid`] for an unknown slot and a decode error if the stored bytes are
    /// invalid.
    pub fn get_property(
        &self,
        id: NetId,
        component: ComponentId,
        property: PropertyId,
    ) -> Result<Value> {
        let def = self
            .registry
            .component(component)
            .ok_or(ReplicationError::Invalid("unknown component id"))?;
        let pdef = def
            .properties
            .get(usize::from(property.0))
            .ok_or(ReplicationError::Invalid("unknown property id"))?;
        let e = self
            .world
            .entity(id)
            .ok_or(ReplicationError::UnknownEntity(id))?;
        let ec = e
            .comps
            .iter()
            .find(|c| c.id == component)
            .ok_or(ReplicationError::Invalid("entity lacks this component"))?;
        let bytes = &e.props[ec.start + usize::from(property.0)].bytes;
        let mut r = Reader::new(bytes);
        pdef.spec.decode(&mut r)
    }

    fn check_position(&self, p: [f32; 3]) -> Result<()> {
        if p.iter()
            .all(|v| v.is_finite() && v.abs() <= self.limits.max_abs_position)
        {
            Ok(())
        } else {
            Err(ReplicationError::Invalid(
                "position must be finite and within max_abs_position",
            ))
        }
    }

    /// Moves an entity (updates the spatial index). Positions are server-side relevancy data;
    /// replicate a position component separately if clients need it.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::Invalid`] for a position out of bounds and
    /// [`ReplicationError::UnknownEntity`] for a missing entity.
    pub fn set_position(&mut self, id: NetId, position: [f32; 3]) -> Result<()> {
        self.check_position(position)?;
        self.world.move_to(id, position)
    }

    /// Server-side position of the entity, if it has one.
    pub fn position(&self, id: NetId) -> Option<[f32; 3]> {
        self.world.entity(id)?.position
    }

    /// Sets the host-defined tag of an entity.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::UnknownEntity`] when the entity does not exist.
    pub fn set_tag(&mut self, id: NetId, tag: u32) -> Result<()> {
        self.world
            .entity_mut(id)
            .ok_or(ReplicationError::UnknownEntity(id))?
            .tag = tag;
        Ok(())
    }

    /// Changes the owner. Peers whose component visibility depends on ownership receive a
    /// despawn followed by a fresh spawn; others receive a small owner update.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::UnknownPeer`], [`ReplicationError::UnknownEntity`], or
    /// [`ReplicationError::Invalid`] when an owner-only entity would lose its owner.
    pub fn set_owner(&mut self, id: NetId, owner: Option<PeerId>) -> Result<()> {
        if let Some(o) = owner
            && !self.peers.contains_key(&o)
        {
            return Err(ReplicationError::UnknownPeer(o));
        }
        let e = self
            .world
            .entity_mut(id)
            .ok_or(ReplicationError::UnknownEntity(id))?;
        if e.mode == EntityRelevance::OwnerOnly && owner.is_none() {
            return Err(ReplicationError::Invalid(
                "owner-only entity needs an owner",
            ));
        }
        e.owner = owner;
        Ok(())
    }

    /// Owner of the entity, if any.
    pub fn owner(&self, id: NetId) -> Option<PeerId> {
        self.world.entity(id)?.owner
    }

    // ------------------------------------------------------------------------------- peers

    /// Starts tracking a peer.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::Invalid`] when the peer was already added and
    /// [`ReplicationError::Limit`] when `max_peers` is reached.
    pub fn add_peer(&mut self, peer: PeerId) -> Result<()> {
        if self.peers.contains_key(&peer) {
            return Err(ReplicationError::Invalid("peer already added"));
        }
        if self.peers.len() >= self.limits.max_peers {
            return Err(ReplicationError::Limit("max_peers reached"));
        }
        let state = PeerState::new(
            peer,
            self.registry.rpcs().len(),
            self.invalid_calls_per_sec(),
            |i| self.registry.rpcs()[i].max_calls_per_sec.max(1) as f32,
        );
        self.peers.insert(peer, state);
        Ok(())
    }

    /// Drops all replication state of a peer, including its undrained events, and clears
    /// ownership of its entities.
    pub fn remove_peer(&mut self, peer: PeerId) -> bool {
        if self.peers.remove(&peer).is_none() {
            return false;
        }
        self.events.retain(|event| event_peer(event) != peer);
        let owned: Vec<NetId> = self
            .world
            .iter()
            .filter(|e| e.owner == Some(peer))
            .map(|e| e.id)
            .collect();
        for id in owned {
            if let Some(e) = self.world.entity_mut(id) {
                e.owner = None;
            }
        }
        true
    }

    /// Ids of the added peers in ascending order.
    pub fn peers(&self) -> Vec<PeerId> {
        self.peers.keys().copied().collect()
    }

    /// Sets the center and radius of the peer's interest sphere. Spatial entities outside it
    /// (plus hysteresis) are never encoded for the peer.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::Invalid`] for a position or radius out of range and
    /// [`ReplicationError::UnknownPeer`] for an unknown peer.
    pub fn set_peer_view(&mut self, peer: PeerId, position: [f32; 3], radius: f32) -> Result<()> {
        self.check_position(position)?;
        if !radius.is_finite() || radius < 0.0 || radius > self.limits.max_view_radius {
            return Err(ReplicationError::Invalid("view radius out of range"));
        }
        self.peers
            .get_mut(&peer)
            .ok_or(ReplicationError::UnknownPeer(peer))?
            .view = Some((position, radius));
        Ok(())
    }

    /// Installs (or clears) the custom relevancy callback.
    pub fn set_relevance_callback(&mut self, callback: Option<RelevanceFn>) {
        self.callback = callback;
    }

    /// True once `peer` acknowledged the spawn of `id` and has not been told to despawn it.
    pub fn is_live_for(&self, peer: PeerId, id: NetId) -> bool {
        self.peers
            .get(&peer)
            .and_then(|p| p.records.get(&id))
            .is_some_and(|r| r.phase == Phase::Live)
    }

    /// True while the server tracks any state (including pending despawns) for the pair.
    pub fn is_tracked_for(&self, peer: PeerId, id: NetId) -> bool {
        self.peers
            .get(&peer)
            .is_some_and(|p| p.records.contains_key(&id))
    }

    // ------------------------------------------------------------------------ packet flow

    /// Builds this tick's packets for `peer`.
    ///
    /// `budget_bytes` caps the total payload bytes across the returned packets and `max_payload`
    /// caps each packet (use the transport's smallest payload limit, about 1100 bytes for QUIC
    /// datagrams). Both are hard limits. Higher-priority and longer-starved work goes first, so
    /// a tight budget delays low-priority updates but never starves them.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::Invalid`] when `max_payload` is below `MIN_PAYLOAD` and
    /// [`ReplicationError::UnknownPeer`] for an unknown peer.
    pub fn build(
        &mut self,
        peer: PeerId,
        tick: u32,
        budget_bytes: usize,
        max_payload: usize,
    ) -> Result<Vec<OutPacket>> {
        if max_payload < MIN_PAYLOAD {
            return Err(ReplicationError::Invalid(
                "max_payload below the 64 byte minimum",
            ));
        }
        self.tick = self.tick.max(tick);
        let st = self
            .peers
            .get_mut(&peer)
            .ok_or(ReplicationError::UnknownPeer(peer))?;
        let ctx = build::Ctx {
            registry: &self.registry,
            cfg: &self.cfg,
            limits: &self.limits,
            world: &self.world,
            callback: self.callback.as_ref(),
            fingerprint: self.fingerprint,
            min_interval: &self.min_interval,
        };
        Ok(build::build_peer(
            &ctx,
            peer,
            st,
            tick,
            budget_bytes,
            max_payload,
        ))
    }

    /// Reports that the transport refused packet `sequence` for `peer` (for example
    /// `Error::QueueFull`), so its content is resent immediately instead of after a timeout.
    pub fn mark_unsent(&mut self, peer: PeerId, sequence: u32) -> bool {
        self.peers
            .get_mut(&peer)
            .is_some_and(|p| p.mark_unsent(sequence))
    }

    /// Consumes bytes received from `peer` on `Lane::REPLICATION` (acknowledgements) or
    /// `Lane::RPC` (client calls). Individual RPC calls that fail validation are reported as
    /// `ServerEvent::RpcRejected` and return `Ok`.
    ///
    /// Each peer owns a reserved share of the event queue (see [`Self::peer_event_capacity`]),
    /// so one peer can never displace another's events. An RPC packet whose calls might not fit
    /// the sender's remaining share is refused whole with [`ReplicationError::Backpressure`]
    /// and counted in `PeerTelemetry::rpc_packets_refused`; nothing in it is consumed. Call
    /// [`Self::drain_events`] and offer the packet again (or stop reading that peer).
    /// Any other `Err` means the bytes were not a valid packet.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::UnknownPeer`], [`ReplicationError::Backpressure`], or a packet
    /// error (`Malformed`, `Limit`, `SchemaMismatch`) for bad bytes.
    pub fn receive(&mut self, peer: PeerId, bytes: &[u8]) -> Result<()> {
        if bytes.len() > self.limits.max_packet_bytes {
            return Err(ReplicationError::Limit("packet above max_packet_bytes"));
        }
        if !self.peers.contains_key(&peer) {
            return Err(ReplicationError::UnknownPeer(peer));
        }
        let mut r = Reader::new(bytes);
        match read_common(&mut r, self.fingerprint)? {
            KIND_ACK => {
                let largest = r.u32()?;
                let bits = r.u64()?;
                r.end()?;
                let (tick, cfg) = (self.tick, &self.cfg);
                let st = self
                    .peers
                    .get_mut(&peer)
                    .ok_or(ReplicationError::UnknownPeer(peer))?;
                st.on_ack(largest, bits, tick, cfg)
            }
            KIND_RPC => {
                let calls = read_calls(&mut r, &self.limits)?;
                let capacity = self.peer_event_capacity();
                let st = self
                    .peers
                    .get_mut(&peer)
                    .ok_or(ReplicationError::UnknownPeer(peer))?;
                // Each call produces at most one event, so this reservation check is exact.
                if st.pending_events + calls.len() > capacity {
                    st.tel.rpc_packets_refused += 1;
                    return Err(ReplicationError::Backpressure(peer));
                }
                for call in calls {
                    self.handle_call(peer, call);
                }
                Ok(())
            }
            _ => Err(ReplicationError::Malformed(
                "clients may only send acks and rpcs",
            )),
        }
    }

    // ---------------------------------------------------------------------------- telemetry

    /// Counters of one peer.
    pub fn peer_telemetry(&self, peer: PeerId) -> Option<&PeerTelemetry> {
        self.peers.get(&peer).map(|p| &p.tel)
    }

    /// A snapshot of server and per-peer counters.
    pub fn telemetry(&self) -> ServerTelemetry {
        ServerTelemetry {
            tick: self.tick,
            entities: self.world.len(),
            peers: self.peers.values().map(|p| p.tel.clone()).collect(),
            // Capacity is reserved per peer, so the server never drops an event.
            events_dropped: 0,
        }
    }
}
