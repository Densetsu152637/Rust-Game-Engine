//! Client side of delta mode: link events, replication events and pose application.
use super::{Cx, DeltaCounters, LanePayload, emit_soft};
use crate::networking::{
    NetworkVelocity, error,
    registry::{self, Ids, POSE_PROPERTIES, POSITION, ROTATION, SCALE, VELOCITY},
    transport,
    voice::ClientVoice,
};
use crate::{Result, Transform};
use engine_net_replication::{
    ClientEvent, NetId, PropertyChange, PropertyId, ReplicationClient, Value,
};
use engine_network::{Lane, LinkEvent, MessageEndpoint, SERVER_PEER};
use glam::Quat;
use std::collections::{BTreeMap, BTreeSet};

/// Position, rotation, scale and velocity of a mirrored entity.
type PoseValues = ([f32; 3], [f32; 4], [f32; 3], [f32; 3]);

pub(crate) struct ClientSide {
    pub(crate) rc: ReplicationClient,
    pub(super) by_net: BTreeMap<NetId, String>,
    pub(super) by_id: BTreeMap<String, NetId>,
    pub(super) input_tick: u64,
    pub(crate) voice: Option<ClientVoice>,
}

fn quantity(value: &Value) -> Option<[f32; 3]> {
    if let Value::Vec3(v) = value {
        Some(*v)
    } else {
        None
    }
}

impl ClientSide {
    fn read_pose(&self, ids: &Ids, net: NetId) -> Option<PoseValues> {
        let entity = self.rc.entity(net)?;
        let comp = ids.pose.iter().find_map(|id| entity.component(*id))?;
        let position = quantity(comp.values.get(usize::from(POSITION))?)?;
        let Value::Quat(rotation) = comp.values.get(usize::from(ROTATION))? else {
            return None;
        };
        let scale = quantity(comp.values.get(usize::from(SCALE))?)?;
        let velocity = quantity(comp.values.get(usize::from(VELOCITY))?)?;
        Some((position, *rotation, scale, velocity))
    }

    fn apply_pose(
        &self,
        cx: &mut Cx<'_>,
        ids: &Ids,
        net: NetId,
        id: &str,
        alpha: f32,
    ) -> Result<()> {
        let Some((position, rotation, scale, velocity)) = self.read_pose(ids, net) else {
            return Ok(());
        };
        let Some(entity) = crate::services::find_entity(cx.world, id) else {
            return Ok(());
        };
        if !crate::networking::is_remote_replica(cx.world, entity) {
            return Err(error("Remote template ID now belongs to a local entity"));
        }
        let current = cx.world.get::<Transform>(entity).cloned();
        let mut transform = Transform {
            position,
            rotation,
            scale,
            ..Transform::default()
        };
        if let (Some(current), true) = (current, alpha < 1.0) {
            let lerp = |a: [f32; 3], b: [f32; 3]| [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * alpha);
            transform.position = lerp(current.position, position);
            transform.scale = lerp(current.scale, scale);
            transform.rotation = Quat::from_array(current.rotation)
                .slerp(Quat::from_array(rotation), alpha)
                .normalize()
                .to_array();
        }
        crate::transforms::local_matrix(&transform)?;
        cx.world
            .entity_mut(entity)
            .insert((transform, NetworkVelocity(velocity)));
        Ok(())
    }

    fn id_of(&self, ids: &Ids, net: NetId) -> Option<String> {
        let entity = self.rc.entity(net)?;
        match entity.get(ids.id, PropertyId(0))? {
            Value::String(id) => Some(id.clone()),
            _ => None,
        }
    }

    pub(crate) fn before_step(
        &mut self,
        ids: &Ids,
        now_ms: f64,
        dt: f32,
        inbox: &mut Vec<LanePayload>,
        c: &mut DeltaCounters,
        cx: &mut Cx<'_>,
    ) -> Result<()> {
        let events = cx.ep.poll(cx.settings.poll_budget).map_err(transport)?;
        for event in events {
            match event {
                LinkEvent::Authenticated(peer) => emit_soft(
                    cx.world,
                    c,
                    "network.authenticated",
                    None,
                    serde_json::json!({"peer_id":peer}),
                ),
                LinkEvent::Connected(_) => emit_soft(
                    cx.world,
                    c,
                    "network.connected",
                    None,
                    serde_json::json!({}),
                ),
                LinkEvent::Disconnected { reason, .. } => {
                    cx.report.last_error = Some(reason.clone());
                    emit_soft(
                        cx.world,
                        c,
                        "network.disconnected",
                        None,
                        serde_json::json!({"reason":reason}),
                    );
                }
                LinkEvent::Message {
                    lane,
                    delivery,
                    payload,
                    ..
                } => match lane {
                    Lane::REPLICATION | Lane::RPC => {
                        if self.rc.receive(&payload).is_err() {
                            c.malformed_packets += 1;
                        }
                    }
                    Lane::VOICE => {
                        if let Some(voice) = self.voice.as_mut() {
                            voice.receive(&payload, now_ms);
                        }
                    }
                    other => inbox.push(LanePayload {
                        peer: SERVER_PEER,
                        lane: other.0,
                        delivery,
                        bytes: payload,
                    }),
                },
            }
        }
        if let Some(ack) = self.rc.build_ack()
            && cx
                .ep
                .send(SERVER_PEER, ack.lane, ack.delivery, &ack.bytes)
                .is_err()
        {
            c.send_errors += 1;
        }
        let mut fresh = BTreeSet::new();
        for event in self.rc.drain_events() {
            self.handle_event(ids, c, cx, event, &mut fresh)?;
        }
        let alpha = if cx.settings.remote_smoothing_hz > 0.0 {
            1.0 - (-cx.settings.remote_smoothing_hz * dt).exp()
        } else {
            1.0
        };
        let mapped: Vec<(NetId, String)> =
            self.by_net.iter().map(|(n, id)| (*n, id.clone())).collect();
        for (net, id) in mapped {
            let alpha = if fresh.contains(&net) { 1.0 } else { alpha };
            self.apply_pose(cx, ids, net, &id, alpha)?;
        }
        // Authored remote templates exist only while the server replicates them.
        for id in cx.templates.keys() {
            if !self.by_id.contains_key(id) {
                crate::networking::despawn_remote(cx.world, id)?;
            }
        }
        crate::refresh_world_transforms(cx.world)?;
        cx.report.connected = !cx.ep.connected_peers().is_empty();
        cx.report.remote_entities = cx
            .templates
            .keys()
            .filter(|id| crate::services::find_entity(cx.world, id).is_some())
            .count();
        cx.report.latest_snapshot_tick =
            (self.rc.server_tick() > 0).then(|| u64::from(self.rc.server_tick()));
        Ok(())
    }

    fn handle_event(
        &mut self,
        ids: &Ids,
        c: &mut DeltaCounters,
        cx: &mut Cx<'_>,
        event: ClientEvent,
        fresh: &mut BTreeSet<NetId>,
    ) -> Result<()> {
        match event {
            ClientEvent::Spawned { entity: net, owned } => {
                let Some(id) = self.id_of(ids, net) else {
                    return Ok(());
                };
                let Some(template) = cx.templates.get(&id) else {
                    return Ok(());
                };
                if self.by_id.contains_key(&id) {
                    return Ok(());
                }
                if let Some(existing) = crate::services::find_entity(cx.world, &id) {
                    if !crate::networking::is_remote_replica(cx.world, existing) {
                        return Err(error("Remote template ID now belongs to a local entity"));
                    }
                } else {
                    crate::networking::spawn_remote(cx.world, template)?;
                }
                self.by_net.insert(net, id.clone());
                self.by_id.insert(id.clone(), net);
                fresh.insert(net);
                c.entities_spawned += 1;
                let target = crate::services::find_entity(cx.world, &id);
                emit_soft(
                    cx.world,
                    c,
                    "network.entity_spawned",
                    target,
                    serde_json::json!({"entity_id":id,"owned":owned}),
                );
            }
            ClientEvent::Despawned { entity: net } => {
                if let Some(id) = self.by_net.remove(&net) {
                    self.by_id.remove(&id);
                    crate::networking::despawn_remote(cx.world, &id)?;
                    c.entities_despawned += 1;
                    emit_soft(
                        cx.world,
                        c,
                        "network.entity_despawned",
                        None,
                        serde_json::json!({"entity_id":id}),
                    );
                }
            }
            ClientEvent::OwnerChanged { entity: net, owned } => {
                if let Some(id) = self.by_net.get(&net).cloned() {
                    emit_soft(
                        cx.world,
                        c,
                        "network.owner_changed",
                        None,
                        serde_json::json!({"entity_id":id,"owned":owned}),
                    );
                }
            }
            ClientEvent::PropertyChanged(change) => self.property_changed(ids, c, cx, &change),
            ClientEvent::RpcReceived { entity, args, .. } => {
                self.rpc_received(c, cx, entity, &args);
            }
        }
        Ok(())
    }

    fn property_changed(
        &self,
        ids: &Ids,
        c: &mut DeltaCounters,
        cx: &mut Cx<'_>,
        change: &PropertyChange,
    ) {
        let Some(id) = self.by_net.get(&change.entity).cloned() else {
            return;
        };
        let name = if Some(change.component) == ids.state {
            cx.settings
                .state_properties
                .get(usize::from(change.property.0))
                .map(|p| p.name.clone())
        } else if cx.settings.property_events && ids.pose.contains(&change.component) {
            POSE_PROPERTIES
                .get(usize::from(change.property.0))
                .map(|n| (*n).to_owned())
        } else {
            None
        };
        if let Some(property) = name {
            emit_soft(
                cx.world,
                c,
                "network.property_changed",
                None,
                serde_json::json!({"entity_id":id,"property":property,"old":registry::value_json(&change.old),"new":registry::value_json(&change.new)}),
            );
        }
    }

    fn rpc_received(
        &self,
        c: &mut DeltaCounters,
        cx: &mut Cx<'_>,
        entity: Option<NetId>,
        args: &[Value],
    ) {
        c.rpc_received += 1;
        let Some((name, payload)) = registry::decode_rpc(args) else {
            c.rpc_rejected += 1;
            return;
        };
        let entity_id = entity.and_then(|e| self.by_net.get(&e).cloned());
        let target = entity_id
            .as_deref()
            .and_then(|id| crate::services::find_entity(cx.world, id));
        emit_soft(
            cx.world,
            c,
            "network.rpc",
            target,
            serde_json::json!({"name":name,"entity_id":entity_id,"payload":payload}),
        );
    }
}
