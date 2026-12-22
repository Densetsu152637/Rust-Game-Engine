//! Host controls of an attached session: link simulation, ownership, disconnects and input.
use super::{
    Endpoint, NetworkConditions, NetworkReplica, NetworkSession, ReplicaAuthority, delta, error,
    transport,
};
use crate::Result;
use bevy_ecs::prelude::*;
use engine_network::{InputCommand, MessageEndpoint, PeerId};
use std::sync::{Mutex, PoisonError};

/// Replace the link simulation of a delta-mode session (`None` removes it). Events still held
/// by the previous simulator are discarded. Authored defaults live in the project's
/// `engine.NetworkSession` component (settable through MCP before a headless run).
///
/// # Errors
///
/// `network.transport` for invalid conditions; `network.runtime.invalid` without a delta-mode
/// session that still has its endpoint.
pub fn set_conditions(world: &mut World, conditions: Option<NetworkConditions>) -> Result<()> {
    if let Some(conditions) = &conditions {
        conditions.validate().map_err(transport)?;
    }
    let mut session = world
        .get_resource_mut::<NetworkSession>()
        .ok_or_else(|| error("No network session"))?;
    let (is_server, lane) = match session.endpoint.take() {
        Some(Endpoint::LaneServer(l)) => (true, l),
        Some(Endpoint::LaneClient(l)) => (false, l),
        other => {
            session.endpoint = other;
            return Err(error("Conditions require a delta-mode session"));
        }
    };
    let lane = lane.into_inner().unwrap_or_else(PoisonError::into_inner);
    let lane = lane
        .with_conditions(conditions.clone())
        .map_err(transport)?;
    let lane = Mutex::new(lane);
    session.endpoint = Some(if is_server {
        Endpoint::LaneServer(lane)
    } else {
        Endpoint::LaneClient(lane)
    });
    session.settings.conditions.clone_from(&conditions);
    session.report.conditions = conditions;
    Ok(())
}

/// Server: grants `peer_id` input ownership of the server-authoritative replica `entity_id`.
/// In delta mode the grant also covers owner RPCs.
///
/// # Errors
///
/// `network.runtime.invalid` for an unknown or non-server replica, without a server session,
/// or (delta mode) a peer that is not admitted. `network.transport` when the snapshot-mode
/// server refuses the grant.
pub fn assign_owner(world: &mut World, entity_id: &str, peer_id: PeerId) -> Result<()> {
    let entity = crate::services::find_entity(world, entity_id)
        .ok_or_else(|| error("Unknown replicated entity"))?;
    if !world
        .get::<NetworkReplica>(entity)
        .is_some_and(|r| r.authority == ReplicaAuthority::Server)
    {
        return Err(error(
            "Input ownership requires a server-authoritative replica",
        ));
    }
    let mut session = world
        .get_resource_mut::<NetworkSession>()
        .ok_or_else(|| error("No network session"))?;
    if let Some(delta::Delta {
        side: delta::Side::Server(server),
        ..
    }) = session.delta.as_mut()
    {
        return delta::assign_owner(server, entity_id, peer_id);
    }
    match session.endpoint.as_mut() {
        Some(Endpoint::Server(server)) => {
            server.assign_owner(entity_id, peer_id).map_err(transport)
        }
        _ => Err(error("Input ownership requires a server session")),
    }
}
/// Revoke a grant before deleting or reassigning a replicated gameplay object.
///
/// # Errors
///
/// `network.runtime.invalid` without a server session.
pub fn revoke_owner(world: &mut World, entity_id: &str) -> Result<()> {
    let mut session = world
        .get_resource_mut::<NetworkSession>()
        .ok_or_else(|| error("No network session"))?;
    if let Some(delta::Delta {
        side: delta::Side::Server(server),
        ..
    }) = session.delta.as_mut()
    {
        delta::revoke_owner(server, entity_id);
        return Ok(());
    }
    match session.endpoint.as_mut() {
        Some(Endpoint::Server(server)) => {
            server.revoke_owner(entity_id);
            Ok(())
        }
        _ => Err(error("Input ownership requires a server session")),
    }
}
/// Host policy can revoke an admitted identity immediately, removing all of its ownership grants.
/// Returns whether the transport held the peer.
///
/// # Errors
///
/// `network.runtime.invalid` without a server session.
pub fn disconnect_peer(world: &mut World, peer_id: PeerId) -> Result<bool> {
    let mut session = world
        .get_resource_mut::<NetworkSession>()
        .ok_or_else(|| error("No network session"))?;
    let NetworkSession {
        endpoint,
        delta,
        report,
        ..
    } = &mut *session;
    if let (
        Some(Endpoint::LaneServer(lane)),
        Some(delta::Delta {
            side: delta::Side::Server(server),
            ..
        }),
    ) = (endpoint.as_mut(), delta.as_mut())
    {
        let removed = lane
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .disconnect(peer_id);
        delta::disconnect_peer(server, peer_id);
        report.peers.retain(|id| *id != peer_id);
        report.connected = !report.peers.is_empty();
        return Ok(removed);
    }
    match endpoint.as_mut() {
        Some(Endpoint::Server(server)) => {
            let removed = server.disconnect(peer_id);
            let pending = server.pending_peers();
            report.peers.retain(|id| *id != peer_id);
            report.pending_peers = pending;
            report.connected = !report.peers.is_empty();
            Ok(removed)
        }
        _ => Err(error("Disconnecting a peer requires a server session")),
    }
}
/// Client: sends an input command to the server.
///
/// # Errors
///
/// `network.runtime.invalid` without a client session, or (delta mode) for an empty, over-long
/// or control-character entity ID, movement outside `[-1, 1]` or a tick that does not
/// increase. `network.transport` when the send fails.
pub fn send_input(world: &mut World, command: InputCommand) -> Result<()> {
    let delta_client = world
        .get_resource::<NetworkSession>()
        .is_some_and(|s| matches!(s.endpoint, Some(Endpoint::LaneClient(_))));
    if delta_client {
        return delta::send_lane_input(world, command);
    }
    let mut session = world
        .get_resource_mut::<NetworkSession>()
        .ok_or_else(|| error("No network session"))?;
    match session.endpoint.as_mut() {
        Some(Endpoint::Client(client)) => client.send_input(command).map_err(transport),
        _ => Err(error("Sending input requires a client session")),
    }
}
