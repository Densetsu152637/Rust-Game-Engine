//! Delta mode: `engine-net-replication` over any `MessageEndpoint`.
//!
//! String entity IDs map to server-allocated `NetId`s. Every replicated entity carries an
//! `engine.id` component (sent with the spawn only) and one `engine.pose.N` component whose
//! priority class comes from its `engine.NetworkReplication`. Clients only act on IDs they
//! authored as `remote` templates; unknown IDs are ignored.
mod api;
mod client;
mod server;

use super::{
    NetworkStatus,
    lagcomp::LagState,
    lane::LaneEndpoint,
    registry::{self, Ids, repl},
    settings::NetworkSettings,
    voice::{ClientVoice, ServerVoice},
};
use crate::{Result, SceneEntity};
use bevy_ecs::prelude::*;
use client::ClientSide;
use engine_net_replication::{
    ReplicationClient, ReplicationLimits, ReplicationRegistry, ReplicationServer, ServerConfig,
};
use engine_network::{Delivery, PeerId};
use serde::Serialize;
use server::ServerSide;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

pub(crate) use api::send_lane_input;
pub use api::{
    ClientRpcTarget, RpcRecipient, is_prediction_payload, rpc_to_clients, rpc_to_server,
    send_lane_payload, set_peer_view, set_state, state, take_lane_payloads, view_tick,
};
pub(crate) use server::{assign_owner, disconnect_peer, revoke_owner};

/// Wire header of an engine input command on `Lane::INPUT`: `[WIRE_VERSION, INPUT_KIND]`.
const INPUT_KIND: u8 = 0x20;
const WIRE_VERSION: u8 = 1;
const INPUT_FIXED: usize = 2 + 8 + 4 + 12;
const MAX_INPUT_TICK_LEAD: u64 = 256;
const MAX_INBOX: usize = 256;
const MAX_INBOX_BYTES: usize = 1 << 20;
const MAX_MALFORMED_BEFORE_KICK: u32 = 64;
const MAX_PACKET: usize = 1200;

/// A payload on a lane the engine does not interpret (prediction traffic on `Lane::INPUT`,
/// `Lane::SESSION` and application lanes).
#[derive(Clone, Debug, PartialEq)]
pub struct LanePayload {
    /// The sending peer; on a client, the server.
    pub peer: PeerId,
    /// The transport lane it arrived on.
    pub lane: u8,
    /// The delivery mode it arrived with.
    pub delivery: Delivery,
    /// The payload, as received from the peer and not validated.
    pub bytes: Vec<u8>,
}

/// Delta-mode counters of one end of a session (part of the network status report).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct DeltaCounters {
    /// RPC packets sent.
    pub rpc_sent: u64,
    /// RPC calls received.
    pub rpc_received: u64,
    /// Calls refused by the allow-list, bad JSON or the server's validation.
    pub rpc_rejected: u64,
    /// Network events the engine event queue did not accept.
    pub events_dropped: u64,
    /// Received packets the replication layer refused.
    pub malformed_packets: u64,
    /// Acknowledgement, replication or voice packets that could not be sent.
    pub send_errors: u64,
    /// Server: received packets dropped because the replication queue stayed full.
    pub backpressure_drops: u64,
    /// Lane payloads dropped because the inbox was full.
    pub lane_payloads_dropped: u64,
    /// Server: entities put into replication. Client: templates matched to a server entity.
    pub entities_spawned: u64,
    /// Server: entities removed from replication. Client: mirrored entities removed.
    pub entities_despawned: u64,
}

pub(crate) enum Side {
    Server(Box<ServerSide>),
    Client(Box<ClientSide>),
}

pub(crate) struct Delta {
    pub(crate) registry: Arc<ReplicationRegistry>,
    pub(crate) ids: Ids,
    pub(crate) now_ms: f64,
    pub(crate) inbox: VecDeque<LanePayload>,
    inbox_bytes: usize,
    pub(crate) c: DeltaCounters,
    pub(crate) side: Side,
}

fn limits(settings: &NetworkSettings) -> ReplicationLimits {
    ReplicationLimits {
        max_entities: settings.max_entities,
        max_entities_per_peer: settings.max_entities,
        max_entity_bytes: 600,
        ..ReplicationLimits::default()
    }
}

impl Delta {
    pub(crate) fn new(settings: &NetworkSettings, server: bool) -> Result<Self> {
        let (registry, ids) = registry::build(settings)?;
        let side = if server {
            let config = ServerConfig {
                tick_rate_hz: settings.tick_rate_hz(),
                grid_cell_size: (settings.view_radius / 2.0).max(1.0),
                ..ServerConfig::default()
            };
            Side::Server(Box::new(ServerSide {
                rs: ReplicationServer::new(registry.clone(), limits(settings), config)
                    .map_err(repl)?,
                entries: BTreeMap::new(),
                by_net: BTreeMap::new(),
                owners: BTreeMap::new(),
                connected: BTreeSet::new(),
                views: BTreeMap::new(),
                budgets: BTreeMap::new(),
                input_ticks: BTreeMap::new(),
                malformed: BTreeMap::new(),
                last_tick: 0,
                lag: LagState::new(settings)?,
                voice: settings.voice.as_ref().map(ServerVoice::new).transpose()?,
            }))
        } else {
            Side::Client(Box::new(ClientSide {
                rc: ReplicationClient::new(registry.clone(), limits(settings)).map_err(repl)?,
                by_net: BTreeMap::new(),
                by_id: BTreeMap::new(),
                input_tick: 0,
                voice: settings.voice.as_ref().map(ClientVoice::new).transpose()?,
            }))
        };
        Ok(Self {
            registry,
            ids,
            now_ms: 0.0,
            inbox: VecDeque::new(),
            inbox_bytes: 0,
            c: DeltaCounters::default(),
            side,
        })
    }

    pub(crate) fn push_inbox(&mut self, payload: LanePayload) {
        if self.inbox.len() >= MAX_INBOX || self.inbox_bytes + payload.bytes.len() > MAX_INBOX_BYTES
        {
            self.c.lane_payloads_dropped += 1;
            return;
        }
        self.inbox_bytes += payload.bytes.len();
        self.inbox.push_back(payload);
    }
    pub(crate) fn take_inbox(&mut self) -> Vec<LanePayload> {
        self.inbox_bytes = 0;
        self.inbox.drain(..).collect()
    }
}

/// Emits an engine event, counting (instead of failing the tick) when the queue is full.
fn emit_soft(
    world: &mut World,
    c: &mut DeltaCounters,
    name: &str,
    target: Option<Entity>,
    payload: serde_json::Value,
) {
    if super::emit(world, name, target, payload).is_err() {
        c.events_dropped += 1;
    }
}

/// Shared per-call context.
pub(crate) struct Cx<'a> {
    pub(crate) world: &'a mut World,
    pub(crate) ep: &'a mut LaneEndpoint,
    pub(crate) settings: &'a NetworkSettings,
    pub(crate) report: &'a mut NetworkStatus,
    pub(crate) templates: &'a BTreeMap<String, SceneEntity>,
}

fn encode_input(command: &engine_network::InputCommand) -> Vec<u8> {
    let mut out = Vec::with_capacity(INPUT_FIXED + command.entity_id.len());
    out.extend_from_slice(&[WIRE_VERSION, INPUT_KIND]);
    out.extend_from_slice(&command.tick.to_le_bytes());
    out.extend_from_slice(&command.buttons.to_le_bytes());
    for v in command.movement {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(command.entity_id.as_bytes());
    out
}
fn decode_input(bytes: &[u8]) -> Option<engine_network::InputCommand> {
    if bytes.len() <= INPUT_FIXED || bytes.len() > INPUT_FIXED + 128 || bytes[1] != INPUT_KIND {
        return None;
    }
    let f = |i: usize| -> Option<f32> {
        Some(f32::from_le_bytes(bytes.get(i..i + 4)?.try_into().ok()?))
    };
    let entity_id = std::str::from_utf8(&bytes[INPUT_FIXED..]).ok()?;
    if entity_id.chars().any(char::is_control) {
        return None;
    }
    let movement = [f(14)?, f(18)?, f(22)?];
    if movement.iter().any(|v| !v.is_finite() || v.abs() > 1.0) {
        return None;
    }
    Some(engine_network::InputCommand {
        tick: u64::from_le_bytes(bytes.get(2..10)?.try_into().ok()?),
        entity_id: entity_id.into(),
        movement,
        buttons: u32::from_le_bytes(bytes.get(10..14)?.try_into().ok()?),
    })
}
