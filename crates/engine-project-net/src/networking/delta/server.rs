//! Server side of delta mode: link events, client input, entity replication and ownership.
use super::{
    Cx, DeltaCounters, INPUT_KIND, LanePayload, MAX_INPUT_TICK_LEAD, MAX_MALFORMED_BEFORE_KICK,
    MAX_PACKET, decode_input, emit_soft,
};
use crate::networking::{
    NetworkReplica, NetworkVelocity, ReplicaAuthority,
    components::{NetworkReplication, NetworkVoice, RelevanceRule},
    error,
    lagcomp::LagState,
    registry::{self, Ids, repl},
    settings::NetworkSettings,
    transport,
    voice::ServerVoice,
};
use crate::{Result, Transform, runtime::AuthoredId};
use bevy_ecs::prelude::*;
use engine_net_replication::{
    BandwidthBudget, EntityInit, NetId, PropertyId, ReplicationError, ReplicationServer,
    ServerEvent, Value,
};
use engine_network::{Delivery, Error as NetError, Lane, LinkEvent, MessageEndpoint, PeerId};
use glam::Quat;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Entry {
    pub(super) net: NetId,
    tier: usize,
    relevance: RelevanceRule,
    last_pose_tick: u32,
}
pub(super) struct PeerView {
    pub(super) center: Option<[f32; 3]>,
    pub(super) radius: f32,
}

struct Live {
    pos: [f32; 3],
    rot: [f32; 4],
    scale: [f32; 3],
    vel: [f32; 3],
    rule: NetworkReplication,
}

pub(crate) struct ServerSide {
    pub(crate) rs: ReplicationServer,
    pub(super) entries: BTreeMap<String, Entry>,
    pub(super) by_net: BTreeMap<NetId, String>,
    pub(crate) owners: BTreeMap<String, PeerId>,
    pub(super) connected: BTreeSet<PeerId>,
    pub(super) views: BTreeMap<PeerId, PeerView>,
    pub(super) budgets: BTreeMap<PeerId, BandwidthBudget>,
    pub(super) input_ticks: BTreeMap<PeerId, u64>,
    pub(super) malformed: BTreeMap<PeerId, u32>,
    pub(crate) last_tick: u64,
    pub(crate) lag: LagState,
    pub(crate) voice: Option<ServerVoice>,
}

impl ServerSide {
    fn remove_entry(&mut self, id: &str, c: &mut DeltaCounters) {
        if let Some(entry) = self.entries.remove(id) {
            self.by_net.remove(&entry.net);
            let _ = self.rs.despawn(entry.net);
            c.entities_despawned += 1;
        }
    }

    fn forget_peer(&mut self, peer: PeerId) {
        self.rs.remove_peer(peer);
        self.connected.remove(&peer);
        self.views.remove(&peer);
        self.budgets.remove(&peer);
        self.input_ticks.remove(&peer);
        self.malformed.remove(&peer);
        self.owners.retain(|_, owner| *owner != peer);
        if let Some(voice) = self.voice.as_mut() {
            voice.remove_peer(peer);
        }
    }

    fn drain_rpc_events(&mut self, d_ids: &Ids, cx: &mut Cx<'_>, c: &mut DeltaCounters) {
        for event in self.rs.drain_events() {
            match event {
                ServerEvent::RpcReceived {
                    peer,
                    rpc,
                    entity,
                    args,
                } => {
                    c.rpc_received += 1;
                    let Some((name, payload)) = registry::decode_rpc(&args) else {
                        c.rpc_rejected += 1;
                        continue;
                    };
                    if cx
                        .settings
                        .rpc_allowlist
                        .as_ref()
                        .is_some_and(|allowed| !allowed.contains(&name))
                    {
                        c.rpc_rejected += 1;
                        continue;
                    }
                    let entity_id = entity.and_then(|e| self.by_net.get(&e).cloned());
                    let target = entity_id
                        .as_deref()
                        .and_then(|id| crate::services::find_entity(cx.world, id));
                    let owned = rpc == d_ids.call_owned;
                    emit_soft(
                        cx.world,
                        c,
                        "network.rpc",
                        target,
                        serde_json::json!({"peer_id":peer,"name":name,"entity_id":entity_id,"owned":owned,"payload":payload}),
                    );
                }
                ServerEvent::RpcRejected { peer, reason, .. } => {
                    c.rpc_rejected += 1;
                    emit_soft(
                        cx.world,
                        c,
                        "network.rpc_rejected",
                        None,
                        serde_json::json!({"peer_id":peer,"reason":reason.as_str()}),
                    );
                }
            }
        }
    }

    fn handle_input(&mut self, cx: &mut Cx<'_>, c: &mut DeltaCounters, peer: PeerId, bytes: &[u8]) {
        let Some(command) = decode_input(bytes) else {
            self.reject_input(cx, c, peer, "malformed input");
            return;
        };
        let target = crate::services::find_entity(cx.world, &command.entity_id);
        let server_replica = target.is_some_and(|e| {
            cx.world
                .get::<NetworkReplica>(e)
                .is_some_and(|r| r.authority == ReplicaAuthority::Server)
        });
        let owned = self.owners.get(&command.entity_id) == Some(&peer);
        let last = self.input_ticks.get(&peer).copied();
        let reason = if !owned {
            Some("peer does not own the entity")
        } else if !server_replica {
            Some("replica no longer exists")
        } else if last.is_some_and(|l| command.tick <= l) {
            Some("input tick replayed")
        } else if command.tick > self.last_tick.saturating_add(MAX_INPUT_TICK_LEAD) {
            Some("input tick too far ahead")
        } else {
            None
        };
        if let Some(reason) = reason {
            if reason == "replica no longer exists" {
                self.owners.remove(&command.entity_id);
            }
            self.reject_input(cx, c, peer, reason);
            return;
        }
        self.input_ticks.insert(peer, command.tick);
        cx.report.accepted_inputs = cx.report.accepted_inputs.saturating_add(1);
        emit_soft(
            cx.world,
            c,
            "network.input",
            target,
            serde_json::json!({"peer_id":peer,"tick":command.tick,"entity_id":command.entity_id,"movement":command.movement,"buttons":command.buttons}),
        );
    }

    fn reject_input(&mut self, cx: &mut Cx<'_>, c: &mut DeltaCounters, peer: PeerId, reason: &str) {
        cx.report.rejected_inputs = cx.report.rejected_inputs.saturating_add(1);
        emit_soft(
            cx.world,
            c,
            "network.input_rejected",
            None,
            serde_json::json!({"peer_id":peer,"reason":reason}),
        );
    }

    fn malformed(&mut self, cx: &mut Cx<'_>, c: &mut DeltaCounters, peer: PeerId) {
        c.malformed_packets += 1;
        let count = self.malformed.entry(peer).or_default();
        *count += 1;
        if *count > MAX_MALFORMED_BEFORE_KICK {
            cx.ep.disconnect(peer);
        }
    }

    pub(crate) fn before_step(
        &mut self,
        ids: &Ids,
        now_ms: f64,
        inbox: &mut Vec<LanePayload>,
        c: &mut DeltaCounters,
        cx: &mut Cx<'_>,
    ) -> Result<()> {
        let events = cx.ep.poll(cx.settings.poll_budget).map_err(transport)?;
        for event in events {
            match event {
                LinkEvent::Authenticated(peer) => {
                    emit_soft(
                        cx.world,
                        c,
                        "network.authenticated",
                        None,
                        serde_json::json!({"peer_id":peer}),
                    );
                }
                LinkEvent::Connected(peer) => self.admit_peer(cx, c, peer),
                LinkEvent::Disconnected { peer, reason } => {
                    self.forget_peer(peer);
                    cx.report.last_error = Some(reason.clone());
                    emit_soft(
                        cx.world,
                        c,
                        "network.disconnected",
                        None,
                        serde_json::json!({"peer_id":peer,"reason":reason}),
                    );
                }
                LinkEvent::Message {
                    peer,
                    lane,
                    delivery,
                    payload,
                } => {
                    if !self.connected.contains(&peer) {
                        continue;
                    }
                    let message = LanePayload {
                        peer,
                        lane: lane.0,
                        delivery,
                        bytes: payload,
                    };
                    inbox.extend(self.handle_message(ids, now_ms, c, cx, message));
                }
            }
        }
        self.drain_rpc_events(ids, cx, c);
        cx.report.peers = self.connected.iter().copied().collect();
        cx.report.pending_peers = 0;
        cx.report.connected = !self.connected.is_empty();
        Ok(())
    }

    fn admit_peer(&mut self, cx: &mut Cx<'_>, c: &mut DeltaCounters, peer: PeerId) {
        if self.rs.add_peer(peer).is_err() {
            cx.ep.disconnect(peer);
            return;
        }
        self.connected.insert(peer);
        self.views.insert(
            peer,
            PeerView {
                center: None,
                radius: cx.settings.view_radius,
            },
        );
        if let Some(voice) = self.voice.as_mut() {
            voice.add_peer(peer);
        }
        emit_soft(
            cx.world,
            c,
            "network.connected",
            None,
            serde_json::json!({"peer_id":peer}),
        );
    }

    /// Handles a message of an admitted peer; returns it when the engine does not interpret it.
    fn handle_message(
        &mut self,
        ids: &Ids,
        now_ms: f64,
        c: &mut DeltaCounters,
        cx: &mut Cx<'_>,
        message: LanePayload,
    ) -> Option<LanePayload> {
        let peer = message.peer;
        match Lane(message.lane) {
            Lane::REPLICATION | Lane::RPC => {
                let mut result = self.rs.receive(peer, &message.bytes);
                if matches!(result, Err(ReplicationError::Backpressure(_))) {
                    self.drain_rpc_events(ids, cx, c);
                    result = self.rs.receive(peer, &message.bytes);
                }
                match result {
                    Ok(()) => {}
                    Err(ReplicationError::Backpressure(_)) => {
                        c.backpressure_drops += 1;
                    }
                    Err(_) => self.malformed(cx, c, peer),
                }
            }
            Lane::INPUT if message.bytes.get(1) == Some(&INPUT_KIND) => {
                self.handle_input(cx, c, peer, &message.bytes);
            }
            Lane::VOICE => {
                if let Some(voice) = self.voice.as_mut() {
                    let copies = voice.route(peer, &message.bytes, now_ms);
                    for (listener, bytes) in copies {
                        if cx
                            .ep
                            .send(
                                listener,
                                engine_net_voice::VOICE_LANE,
                                engine_net_voice::VOICE_DELIVERY,
                                &bytes,
                            )
                            .is_err()
                        {
                            c.send_errors += 1;
                        }
                    }
                }
            }
            _ => return Some(message),
        }
        None
    }

    pub(crate) fn after_step(
        &mut self,
        ids: &Ids,
        c: &mut DeltaCounters,
        cx: &mut Cx<'_>,
        tick: u64,
    ) -> Result<()> {
        self.last_tick = tick;
        let tick32 = tick as u32;
        let live = live_replicas(cx.world)?;
        let gone: Vec<String> = self
            .entries
            .keys()
            .filter(|id| !live.contains_key(*id))
            .cloned()
            .collect();
        for id in gone {
            self.remove_entry(&id, c);
        }
        for (id, l) in &live {
            self.replicate(ids, cx.settings, c, id, l)?;
        }
        self.sync_voice_and_views(cx.world, &live);
        self.build_and_send(c, cx, tick32);
        self.lag.record(cx.world, tick);
        Ok(())
    }

    /// Spawns or updates the replication entry of one live replica.
    fn replicate(
        &mut self,
        ids: &Ids,
        settings: &NetworkSettings,
        c: &mut DeltaCounters,
        id: &str,
        l: &Live,
    ) -> Result<()> {
        let tier = registry::tier_for(l.rule.priority);
        let owner = self
            .owners
            .get(id)
            .copied()
            .filter(|p| self.connected.contains(p));
        if self
            .entries
            .get(id)
            .is_some_and(|e| e.tier != tier || e.relevance != l.rule.relevance)
        {
            self.remove_entry(id, c);
        }
        if !self.entries.contains_key(id) {
            return self.spawn_entry(ids, settings, c, id, l);
        }
        let tick32 = self.last_tick as u32;
        let (net, last) = {
            let e = &self.entries[id];
            (e.net, e.last_pose_tick)
        };
        if self.rs.owner(net) != owner && self.rs.set_owner(net, owner).is_err() {
            self.remove_entry(id, c);
            return Ok(());
        }
        self.rs.set_position(net, l.pos).map_err(repl)?;
        let interval = if l.rule.max_update_hz > 0.0 {
            ((settings.tick_rate_hz() as f32 / l.rule.max_update_hz).ceil() as u32).max(1)
        } else {
            1
        };
        if tick32.wrapping_sub(last) >= interval {
            for (property, value) in pose_values(l).into_iter().enumerate() {
                self.rs
                    .set_property(net, ids.pose[tier], PropertyId(property as u8), &value)
                    .map_err(repl)?;
            }
            if let Some(entry) = self.entries.get_mut(id) {
                entry.last_pose_tick = tick32;
            }
        }
        Ok(())
    }

    fn spawn_entry(
        &mut self,
        ids: &Ids,
        settings: &NetworkSettings,
        c: &mut DeltaCounters,
        id: &str,
        l: &Live,
    ) -> Result<()> {
        let tier = registry::tier_for(l.rule.priority);
        let owner = self
            .owners
            .get(id)
            .copied()
            .filter(|p| self.connected.contains(p));
        if l.rule.relevance == RelevanceRule::OwnerOnly && owner.is_none() {
            return Ok(());
        }
        let mut init = EntityInit::new()
            .at(l.pos)
            .relevance(l.rule.relevance.into())
            .component(ids.id, vec![Value::String(id.to_owned())])
            .component(ids.pose[tier], pose_values(l));
        if let Some(owner) = owner {
            init = init.owner(owner);
        }
        if let Some(state) = ids.state {
            init = init.component(state, registry::default_state(settings));
        }
        let net = self.rs.spawn(init).map_err(repl)?;
        self.by_net.insert(net, id.to_owned());
        self.entries.insert(
            id.to_owned(),
            Entry {
                net,
                tier,
                relevance: l.rule.relevance,
                last_pose_tick: self.last_tick as u32,
            },
        );
        c.entities_spawned += 1;
        Ok(())
    }

    fn sync_voice_and_views(&mut self, world: &World, live: &BTreeMap<String, Live>) {
        if let Some(voice) = self.voice.as_mut() {
            for entity in crate::walk::with::<NetworkVoice>(world) {
                let (Some(spec), Some(id)) =
                    (entity.get::<NetworkVoice>(), entity.get::<AuthoredId>())
                else {
                    continue;
                };
                let Some(&peer) = self.owners.get(&id.id) else {
                    continue;
                };
                if !self.connected.contains(&peer) {
                    continue;
                }
                if let Ok(matrix) = crate::world_transform(world, entity.id()) {
                    let position = matrix.position();
                    if voice.router.set_position(peer, Some(position)).is_ok() {
                        voice.positions.insert(peer, position);
                    }
                }
                voice.narrow.insert(peer, spec.proximity_distance);
                if voice.channels.get(&peer) != Some(&spec.channel) {
                    if let Some(old) = voice.channels.insert(peer, spec.channel) {
                        let _ = voice.router.leave_channel(peer, old);
                    }
                    let _ = voice.router.join_channel(peer, spec.channel);
                }
            }
        }
        let peers: Vec<PeerId> = self.connected.iter().copied().collect();
        for peer in peers {
            let Some(view) = self.views.get(&peer) else {
                continue;
            };
            let center = view.center.or_else(|| {
                self.owners
                    .iter()
                    .filter(|(_, owner)| **owner == peer)
                    .find_map(|(id, _)| live.get(id).map(|l| l.pos))
            });
            if let Some(center) = center {
                let _ = self.rs.set_peer_view(peer, center, view.radius);
            }
        }
    }

    fn build_and_send(&mut self, c: &mut DeltaCounters, cx: &mut Cx<'_>, tick: u32) {
        let rate = cx.settings.tick_rate_hz();
        let bytes_per_second = cx.settings.bytes_per_second;
        for peer in self.connected.iter().copied().collect::<Vec<_>>() {
            let max_payload = [Delivery::Unreliable, Delivery::ReliableOrdered]
                .iter()
                .filter_map(|d| cx.ep.max_payload(peer, *d))
                .min()
                .unwrap_or(0)
                .min(MAX_PACKET);
            if max_payload < engine_net_replication::MIN_PAYLOAD + 600 {
                continue;
            }
            let budget = self
                .budgets
                .entry(peer)
                .or_insert_with(|| BandwidthBudget::new(bytes_per_second, rate))
                .next_tick();
            let Ok(packets) = self.rs.build(peer, tick, budget, max_payload) else {
                continue;
            };
            for packet in packets {
                match cx
                    .ep
                    .send(peer, packet.lane, packet.delivery, &packet.bytes)
                {
                    Ok(()) => {}
                    Err(NetError::QueueFull) => {
                        if let Some(sequence) = packet.sequence {
                            self.rs.mark_unsent(peer, sequence);
                        }
                        c.send_errors += 1;
                    }
                    Err(_) => c.send_errors += 1,
                }
            }
        }
    }
}

/// The server-authoritative replicas of this tick, validated, by authored ID.
fn live_replicas(world: &World) -> Result<BTreeMap<String, Live>> {
    let mut live: BTreeMap<String, Live> = BTreeMap::new();
    for entity in crate::walk::with::<NetworkReplica>(world) {
        let Some(replica) = entity.get::<NetworkReplica>() else {
            continue;
        };
        if replica.authority != ReplicaAuthority::Server {
            continue;
        }
        crate::networking::validate_replica(world, entity.id())?;
        let id = entity
            .get::<AuthoredId>()
            .ok_or_else(|| error("Replica lacks stable ID"))?
            .id
            .clone();
        if id.len() > usize::from(registry::MAX_ID_BYTES) {
            return Err(error("Replicated entity IDs are at most 128 bytes"));
        }
        let transform = entity
            .get::<Transform>()
            .ok_or_else(|| error("Replica lacks Transform"))?;
        crate::transforms::local_matrix(transform)?;
        live.insert(
            id,
            Live {
                pos: transform.position,
                rot: Quat::from_array(transform.rotation).normalize().to_array(),
                scale: transform.scale,
                vel: entity
                    .get::<NetworkVelocity>()
                    .copied()
                    .unwrap_or_default()
                    .0,
                rule: entity
                    .get::<NetworkReplication>()
                    .copied()
                    .unwrap_or_default(),
            },
        );
    }
    Ok(live)
}

fn pose_values(l: &Live) -> Vec<Value> {
    vec![
        Value::Vec3(l.pos),
        Value::Quat(l.rot),
        Value::Vec3(l.scale),
        Value::Vec3(l.vel),
    ]
}

/// Server: grant `peer` input and RPC ownership of an entity (delta mode).
pub(crate) fn assign_owner(server: &mut ServerSide, entity_id: &str, peer: PeerId) -> Result<()> {
    if !server.connected.contains(&peer) {
        return Err(error("Ownership requires an admitted peer"));
    }
    server.owners.insert(entity_id.to_owned(), peer);
    Ok(())
}
pub(crate) fn revoke_owner(server: &mut ServerSide, entity_id: &str) {
    server.owners.remove(entity_id);
}
pub(crate) fn disconnect_peer(server: &mut ServerSide, peer: PeerId) {
    server.forget_peer(peer);
}
