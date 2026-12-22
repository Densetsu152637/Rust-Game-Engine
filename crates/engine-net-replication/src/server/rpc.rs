//! Client RPC validation, the per-peer event queue and server-to-client calls.
use super::peer::Phase;
use super::{ReplicationServer, RpcTarget, ServerEvent};
use crate::NetId;
use crate::error::{ReplicationError, Result};
use crate::packet::{OutPacket, RawCall, decode_args, encode_args, encode_rpc_packet, rpc_packet};
use crate::registry::{RpcDirection, RpcId};
use crate::telemetry::RpcRejectReason;
use crate::value::Value;
use engine_network::PeerId;

impl ReplicationServer {
    /// Events one peer may have queued between [`Self::drain_events`] calls:
    /// `max(max_pending_events / max_peers, max_rpcs_per_packet)`. The whole queue therefore
    /// holds at most `max_peers` times this many events.
    pub fn peer_event_capacity(&self) -> usize {
        (self.limits.max_pending_events / self.limits.max_peers)
            .max(self.limits.max_rpcs_per_packet)
    }

    /// `RpcRejected` events one peer may have queued; further rejections are only counted
    /// (`rpc_rejected`, `rpc_rejections_coalesced`), leaving the rest of the share for valid
    /// calls.
    fn rejection_event_capacity(&self) -> usize {
        (self.peer_event_capacity() / 4).max(1)
    }

    /// Unknown-id and wrong-direction calls share one per-peer token bucket of this rate.
    pub(super) fn invalid_calls_per_sec(&self) -> f32 {
        self.limits.max_rpcs_per_packet as f32
    }

    /// Callers have reserved capacity in `receive`, so this never drops.
    fn push_event(&mut self, peer: PeerId, event: ServerEvent) {
        if let Some(st) = self.peers.get_mut(&peer) {
            st.pending_events += 1;
            if matches!(event, ServerEvent::RpcRejected { .. }) {
                st.pending_rejections += 1;
            }
        }
        self.events.push_back(event);
    }

    /// Takes the accumulated RPC events and frees every peer's reserved share.
    pub fn drain_events(&mut self) -> Vec<ServerEvent> {
        for st in self.peers.values_mut() {
            st.pending_events = 0;
            st.pending_rejections = 0;
        }
        self.events.drain(..).collect()
    }

    pub(super) fn handle_call(&mut self, peer: PeerId, call: RawCall<'_>) {
        let rpc_id = u16::try_from(call.rpc).ok().map(RpcId);
        match self.validate_call(peer, rpc_id, &call) {
            Ok(args) => {
                if let Some(st) = self.peers.get_mut(&peer) {
                    st.tel.rpc_received += 1;
                }
                if let Some(rpc) = rpc_id {
                    self.push_event(
                        peer,
                        ServerEvent::RpcReceived {
                            peer,
                            rpc,
                            entity: call.entity,
                            args,
                        },
                    );
                }
            }
            Err(reason) => {
                let cap = self.rejection_event_capacity();
                let Some(st) = self.peers.get_mut(&peer) else {
                    return;
                };
                st.tel.rpc_received += 1;
                st.tel.rpc_rejected += 1;
                *st.tel
                    .rpc_rejected_by_reason
                    .entry(reason.as_str())
                    .or_default() += 1;
                if st.pending_rejections >= cap {
                    st.tel.rpc_rejections_coalesced += 1;
                    return;
                }
                let known = rpc_id.filter(|id| self.registry.rpc(*id).is_some());
                self.push_event(
                    peer,
                    ServerEvent::RpcRejected {
                        peer,
                        rpc: known,
                        entity: call.entity,
                        reason,
                    },
                );
            }
        }
    }

    fn validate_call(
        &mut self,
        peer: PeerId,
        rpc_id: Option<RpcId>,
        call: &RawCall<'_>,
    ) -> std::result::Result<Vec<Value>, RpcRejectReason> {
        use RpcRejectReason as Why;
        let tick = self.tick;
        let tick_rate = self.cfg.tick_rate_hz as f32;
        let invalid_rate = self.invalid_calls_per_sec();
        let def = rpc_id.and_then(|id| self.registry.rpc(id));
        let st = self.peers.get_mut(&peer).ok_or(Why::UnknownRpc)?;
        // Every attempt consumes a token so malformed spam is throttled too: unknown-id and
        // wrong-direction calls from the peer's shared invalid-call bucket, the rest from the
        // RPC's own bucket.
        let def = match def {
            Some(def) if def.direction == RpcDirection::ClientToServer => def,
            other => {
                if !st.invalid_bucket.take(tick, tick_rate, invalid_rate) {
                    return Err(Why::RateLimited);
                }
                return Err(if other.is_some() {
                    Why::WrongDirection
                } else {
                    Why::UnknownRpc
                });
            }
        };
        let bucket = &mut st.buckets[usize::from(rpc_id.map_or(0, |r| r.0))];
        if !bucket.take(tick, tick_rate, def.max_calls_per_sec.max(1) as f32) {
            return Err(Why::RateLimited);
        }
        match (def.targets_entity, call.entity) {
            (true, None) => return Err(Why::MissingTarget),
            (false, Some(_)) => return Err(Why::UnexpectedTarget),
            _ => {}
        }
        if let Some(id) = call.entity {
            let visible = st.records.get(&id).is_some_and(|r| r.phase == Phase::Live);
            let entity = self.world.entity(id).filter(|_| visible);
            let entity = entity.ok_or(Why::UnknownEntity)?;
            if def.requires_ownership && entity.owner != Some(peer) {
                return Err(Why::NotOwner);
            }
        }
        decode_args(def, call.args).map_err(|_| Why::BadArgs)
    }

    /// Sends a server-to-client RPC. Returns one `(peer, packet)` per recipient; entity-targeted
    /// calls reach only peers that have the entity, so entity IDs never leak to others.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicationError::Invalid`] for an unknown RPC, a wrong direction or target or bad
    /// arguments, [`ReplicationError::UnknownEntity`], [`ReplicationError::UnknownPeer`] or
    /// [`ReplicationError::Limit`] for an oversized payload.
    pub fn call_rpc(
        &mut self,
        rpc: RpcId,
        target: RpcTarget,
        entity: Option<NetId>,
        args: &[Value],
    ) -> Result<Vec<(PeerId, OutPacket)>> {
        let def = self
            .registry
            .rpc(rpc)
            .ok_or(ReplicationError::Invalid("unknown rpc id"))?
            .clone();
        if def.direction != RpcDirection::ServerToClient {
            return Err(ReplicationError::Invalid("rpc is not server-to-client"));
        }
        if def.targets_entity != entity.is_some() {
            return Err(ReplicationError::Invalid("rpc entity target mismatch"));
        }
        if let Some(id) = entity
            && self.world.entity(id).is_none()
        {
            return Err(ReplicationError::UnknownEntity(id));
        }
        let payload = encode_args(&def, args)?;
        if payload.len() > self.limits.max_rpc_payload_bytes {
            return Err(ReplicationError::Limit("rpc payload above limit"));
        }
        let recipients: Vec<PeerId> = match target {
            RpcTarget::Peer(p) => {
                if !self.peers.contains_key(&p) {
                    return Err(ReplicationError::UnknownPeer(p));
                }
                if let Some(id) = entity
                    && !self.is_live_for(p, id)
                {
                    return Err(ReplicationError::Invalid("entity is not live for the peer"));
                }
                vec![p]
            }
            RpcTarget::Owner => {
                let id = entity.ok_or(ReplicationError::Invalid("owner target needs an entity"))?;
                let owner = self
                    .owner(id)
                    .ok_or(ReplicationError::Invalid("entity has no owner"))?;
                if !self.is_live_for(owner, id) {
                    return Err(ReplicationError::Invalid(
                        "entity is not live for its owner",
                    ));
                }
                vec![owner]
            }
            RpcTarget::Relevant => {
                let id =
                    entity.ok_or(ReplicationError::Invalid("relevant target needs an entity"))?;
                self.peers
                    .keys()
                    .copied()
                    .filter(|p| self.is_live_for(*p, id))
                    .collect()
            }
        };
        let bytes = encode_rpc_packet(self.fingerprint, rpc.0, entity, &payload);
        let mut out = Vec::with_capacity(recipients.len());
        for p in recipients {
            if let Some(st) = self.peers.get_mut(&p) {
                st.tel.rpc_sent += 1;
            }
            out.push((p, rpc_packet(&def, bytes.clone())));
        }
        Ok(out)
    }
}
