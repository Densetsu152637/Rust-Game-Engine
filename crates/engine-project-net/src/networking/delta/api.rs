//! Public delta-mode API: RPCs, replicated state, peer views, lane payloads and client input.
use super::{Delta, INPUT_KIND, LanePayload, Side, encode_input};
use crate::Result;
use crate::networking::{
    error,
    registry::{self, repl},
    settings::StateKind,
    transport,
};
use bevy_ecs::prelude::*;
use engine_net_predict::MessageKind;
use engine_net_replication::{PropertyId, RpcTarget};
use engine_network::{Delivery, Lane, MessageEndpoint, PeerId, SERVER_PEER};

/// Who a server-to-client RPC reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RpcRecipient {
    /// One peer.
    Peer(PeerId),
    /// The owner of the target entity.
    Owner,
    /// Every peer that currently has the target entity.
    Relevant,
}

/// What a client-to-server RPC addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClientRpcTarget<'a> {
    /// No entity.
    Session,
    /// An entity the client currently sees.
    Entity(&'a str),
    /// An entity the client owns; the server enforces ownership.
    Owned(&'a str),
}

fn session_parts(
    world: &mut World,
) -> Result<bevy_ecs::change_detection::Mut<'_, crate::networking::NetworkSession>> {
    world
        .get_resource_mut::<crate::networking::NetworkSession>()
        .ok_or_else(|| error("No network session"))
}

/// Server: sends a named JSON RPC to clients. Returns the number of recipients. The payload is
/// at most 768 bytes of JSON.
///
/// # Errors
///
/// - `network.runtime.invalid` for a name that is not 1-64 bytes without control characters,
///   a payload over 768 bytes, a session that is not a delta-mode server, or an entity that is
///   not replicated.
/// - `network.replication` when the replication server refuses the call.
/// - `network.transport` when a send fails; earlier recipients were already sent to.
pub fn rpc_to_clients(
    world: &mut World,
    recipient: RpcRecipient,
    name: &str,
    entity_id: Option<&str>,
    payload: &serde_json::Value,
) -> Result<usize> {
    let args = registry::rpc_args(name, payload)?;
    let mut session = session_parts(world)?;
    let crate::networking::NetworkSession {
        endpoint, delta, ..
    } = &mut *session;
    let (Some(crate::networking::Endpoint::LaneServer(lane)), Some(delta)) =
        (endpoint.as_mut(), delta.as_mut())
    else {
        return Err(error("RPC to clients requires a delta-mode server session"));
    };
    let ids = delta.ids.clone();
    let Side::Server(server) = &mut delta.side else {
        return Err(error("RPC to clients requires a delta-mode server session"));
    };
    let net = match entity_id {
        Some(id) => Some(
            server
                .entries
                .get(id)
                .ok_or_else(|| error("Entity is not replicated"))?
                .net,
        ),
        None => None,
    };
    let rpc = if net.is_some() {
        ids.event_entity
    } else {
        ids.event
    };
    let target = match recipient {
        RpcRecipient::Peer(p) => RpcTarget::Peer(p),
        RpcRecipient::Owner => RpcTarget::Owner,
        RpcRecipient::Relevant => RpcTarget::Relevant,
    };
    let packets = server.rs.call_rpc(rpc, target, net, &args).map_err(repl)?;
    let lane = lane.get_mut().unwrap_or_else(|e| e.into_inner());
    let count = packets.len();
    for (peer, packet) in packets {
        lane.send(peer, packet.lane, packet.delivery, &packet.bytes)
            .map_err(transport)?;
        delta.c.rpc_sent += 1;
    }
    Ok(count)
}

/// Client: sends a named JSON RPC to the server. It surfaces there as a `network.rpc` event
/// after rate, visibility, ownership and argument validation.
///
/// # Errors
///
/// - `network.runtime.invalid` for a name that is not 1-64 bytes without control characters,
///   a payload over 768 bytes, a session that is not a delta-mode client, or an entity that is
///   not replicated to this client.
/// - `network.replication` when the replication client refuses the call.
/// - `network.transport` when the send fails.
pub fn rpc_to_server(
    world: &mut World,
    target: ClientRpcTarget<'_>,
    name: &str,
    payload: &serde_json::Value,
) -> Result<()> {
    let args = registry::rpc_args(name, payload)?;
    let mut session = session_parts(world)?;
    let crate::networking::NetworkSession {
        endpoint, delta, ..
    } = &mut *session;
    let (Some(crate::networking::Endpoint::LaneClient(lane)), Some(delta)) =
        (endpoint.as_mut(), delta.as_mut())
    else {
        return Err(error(
            "RPC to the server requires a delta-mode client session",
        ));
    };
    let ids = delta.ids.clone();
    let Side::Client(client) = &mut delta.side else {
        return Err(error(
            "RPC to the server requires a delta-mode client session",
        ));
    };
    let (rpc, net) = match target {
        ClientRpcTarget::Session => (ids.call, None),
        ClientRpcTarget::Entity(id) | ClientRpcTarget::Owned(id) => {
            let net = *client
                .by_id
                .get(id)
                .ok_or_else(|| error("Entity is not replicated to this client"))?;
            (
                if matches!(target, ClientRpcTarget::Owned(_)) {
                    ids.call_owned
                } else {
                    ids.call_entity
                },
                Some(net),
            )
        }
    };
    let packet = client.rc.call_server(rpc, net, &args).map_err(repl)?;
    lane.get_mut()
        .unwrap_or_else(|e| e.into_inner())
        .send(SERVER_PEER, packet.lane, packet.delivery, &packet.bytes)
        .map_err(transport)?;
    delta.c.rpc_sent += 1;
    Ok(())
}

/// Server: sets a custom replicated state property of an entity (see
/// `NetworkSettings::state_properties`).
///
/// # Errors
///
/// `network.runtime.invalid` without a delta-mode server with state properties, for an unknown
/// property, an entity that is not replicated or a value of the wrong type.
/// `network.replication` when the replication server refuses the value.
pub fn set_state(
    world: &mut World,
    entity_id: &str,
    property: &str,
    value: &serde_json::Value,
) -> Result<()> {
    let mut session = session_parts(world)?;
    let crate::networking::NetworkSession {
        settings, delta, ..
    } = &mut *session;
    let Some(delta) = delta.as_mut() else {
        return Err(error("State requires a delta-mode session"));
    };
    let (Side::Server(server), Some(component)) = (&mut delta.side, delta.ids.state) else {
        return Err(error(
            "State requires a delta-mode server with state properties",
        ));
    };
    let index = settings
        .state_properties
        .iter()
        .position(|p| p.name == property)
        .ok_or_else(|| error("Unknown state property"))?;
    let kind: StateKind = settings.state_properties[index].kind;
    let net = server
        .entries
        .get(entity_id)
        .ok_or_else(|| error("Entity is not replicated"))?
        .net;
    server
        .rs
        .set_property(
            net,
            component,
            PropertyId(index as u8),
            &registry::json_value(kind, value)?,
        )
        .map_err(repl)?;
    Ok(())
}

/// Server or client: the current value of a custom state property. `None` without a delta-mode
/// session, or for an unknown property or entity.
#[must_use]
pub fn state(world: &World, entity_id: &str, property: &str) -> Option<serde_json::Value> {
    let session = world.get_resource::<crate::networking::NetworkSession>()?;
    let delta = session.delta.as_ref()?;
    let component = delta.ids.state?;
    let index = session
        .settings
        .state_properties
        .iter()
        .position(|p| p.name == property)?;
    let value = match &delta.side {
        Side::Server(server) => {
            let net = server.entries.get(entity_id)?.net;
            server
                .rs
                .get_property(net, component, PropertyId(index as u8))
                .ok()?
        }
        Side::Client(client) => {
            let net = *client.by_id.get(entity_id)?;
            client
                .rc
                .entity(net)?
                .get(component, PropertyId(index as u8))?
                .clone()
        }
    };
    Some(registry::value_json(&value))
}

/// Server: fixes (or, with `None`, releases) the center of a peer's view and sets its radius.
/// Without a center the view follows the first entity granted to the peer.
///
/// # Errors
///
/// `network.runtime.invalid` without a delta-mode server session, for a radius that is not
/// finite and nonnegative or an unknown peer. `network.replication` when the replication
/// server refuses the view.
pub fn set_peer_view(
    world: &mut World,
    peer: PeerId,
    center: Option<[f32; 3]>,
    radius: f32,
) -> Result<()> {
    let mut session = session_parts(world)?;
    let Some(delta) = session.delta.as_mut() else {
        return Err(error("Peer views require a delta-mode server session"));
    };
    let Side::Server(server) = &mut delta.side else {
        return Err(error("Peer views require a delta-mode server session"));
    };
    if !radius.is_finite() || radius < 0.0 {
        return Err(error("View radius must be finite and nonnegative"));
    }
    let view = server
        .views
        .get_mut(&peer)
        .ok_or_else(|| error("Unknown peer"))?;
    view.center = center;
    view.radius = radius;
    if let Some(center) = center {
        server
            .rs
            .set_peer_view(peer, center, radius)
            .map_err(repl)?;
    }
    Ok(())
}

/// Client: the server tick the client is displaying, for lag-compensated shot claims. `None`
/// without a delta-mode client session or before the first server tick.
#[must_use]
pub fn view_tick(world: &World) -> Option<f64> {
    let session = world.get_resource::<crate::networking::NetworkSession>()?;
    let Side::Client(client) = &session.delta.as_ref()?.side else {
        return None;
    };
    let tick = client.rc.server_tick();
    (tick > 0).then(|| (f64::from(tick) - session.settings.interpolation_delay_ticks).max(0.0))
}

/// Lane payloads the engine does not interpret (prediction traffic, session and application
/// lanes), oldest first. The inbox is bounded; overflow is counted in the status report.
/// Taking them removes them from the inbox.
#[must_use]
pub fn take_lane_payloads(world: &mut World) -> Vec<LanePayload> {
    world
        .get_resource_mut::<crate::networking::NetworkSession>()
        .and_then(|mut s| s.delta.as_mut().map(Delta::take_inbox))
        .unwrap_or_default()
}

/// Sends a payload on `Lane::INPUT` (prediction), `Lane::SESSION`, `Lane::DEFAULT` or an
/// application lane. A client always addresses the server; `peer` is ignored there.
///
/// # Errors
///
/// `network.runtime.invalid` for a lane the engine owns (including engine input on
/// `Lane::INPUT`) or an invalid lane, and without a delta-mode session. `network.transport`
/// when the send fails.
pub fn send_lane_payload(
    world: &mut World,
    peer: PeerId,
    lane: u8,
    delivery: Delivery,
    bytes: &[u8],
) -> Result<()> {
    let lane = Lane(lane);
    if !lane.is_valid()
        || matches!(lane, Lane::REPLICATION | Lane::RPC | Lane::VOICE)
        || (lane == Lane::INPUT && bytes.get(1) == Some(&INPUT_KIND))
    {
        return Err(error("Lane is owned by the engine"));
    }
    let mut session = session_parts(world)?;
    match session.endpoint.as_mut() {
        Some(crate::networking::Endpoint::LaneServer(l)) => l
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .send(peer, lane, delivery, bytes),
        Some(crate::networking::Endpoint::LaneClient(l)) => l
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .send(SERVER_PEER, lane, delivery, bytes),
        _ => return Err(error("Lane payloads require a delta-mode session")),
    }
    .map_err(transport)
}

/// Whether a lane-`INPUT` payload is prediction traffic (an `engine_net_predict` message).
#[must_use]
pub fn is_prediction_payload(bytes: &[u8]) -> bool {
    MessageKind::peek(bytes).is_some()
}

/// Client: queues an input command on `Lane::INPUT`.
pub(crate) fn send_lane_input(
    world: &mut World,
    command: engine_network::InputCommand,
) -> Result<()> {
    let mut session = session_parts(world)?;
    let crate::networking::NetworkSession {
        endpoint, delta, ..
    } = &mut *session;
    let (Some(crate::networking::Endpoint::LaneClient(lane)), Some(delta)) =
        (endpoint.as_mut(), delta.as_mut())
    else {
        return Err(error("Sending input requires a client session"));
    };
    let Side::Client(client) = &mut delta.side else {
        return Err(error("Sending input requires a client session"));
    };
    if command.entity_id.is_empty()
        || command.entity_id.len() > 128
        || command.entity_id.chars().any(char::is_control)
        || command
            .movement
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 1.0)
        || command.tick <= client.input_tick
    {
        return Err(error(
            "Input needs a valid ID, finite movement in [-1, 1] and an increasing tick",
        ));
    }
    lane.get_mut()
        .unwrap_or_else(|e| e.into_inner())
        .send(
            SERVER_PEER,
            Lane::INPUT,
            Delivery::ReliableOrdered,
            &encode_input(&command),
        )
        .map_err(transport)?;
    client.input_tick = command.tick;
    Ok(())
}
