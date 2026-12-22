//! Snapshot mode: the whole-snapshot replication of the TCP `Server`/`Client` event API.
use super::{
    Endpoint, NetworkReplica, NetworkSession, NetworkStatus, NetworkVelocity, ReplicaAuthority,
    emit, error, is_remote_replica, transport, validate_replica,
};
use crate::{
    Result, Scene, SceneEntity, Transform,
    runtime::{AuthoredId, EntityLookup, ProjectResource},
};
use bevy_ecs::prelude::*;
use engine_network::{ClientEvent, EntitySnapshot, Server, ServerEvent, Snapshot};
use std::collections::{BTreeMap, BTreeSet};

/// Polls the endpoint, emits its events and, on a client, applies the interpolated snapshot.
pub(super) fn before_step(world: &mut World, session: &mut NetworkSession, dt: f32) -> Result<()> {
    match session.endpoint.as_mut() {
        Some(Endpoint::Server(server)) => {
            let events = server
                .poll(session.settings.poll_budget)
                .map_err(transport)?;
            for event in events {
                server_event(world, &mut session.report, server, event)?;
            }
            session.report.peers = server.peer_ids().collect();
            session.report.pending_peers = server.pending_peers();
            session.report.connected = !session.report.peers.is_empty();
        }
        Some(Endpoint::Client(client)) => {
            session.snapshot_age_ticks += f64::from(dt) / session.settings.tick_seconds;
            for event in client
                .poll(session.settings.poll_budget)
                .map_err(transport)?
            {
                client_event(
                    world,
                    &mut session.report,
                    &mut session.snapshot_age_ticks,
                    event,
                )?;
            }
            session.report.connected = client.is_connected();
            session.report.peer_id = client.peer_id();
            if client.is_connected() {
                client.send_heartbeat().map_err(transport)?;
            }
            if let Some(latest) = client.state().latest() {
                let render_tick = latest.tick as f64 - session.settings.interpolation_delay_ticks
                    + session.snapshot_age_ticks;
                if let Some(snapshot) = client.state().sample(render_tick) {
                    apply_remote(world, &session.templates, &snapshot)?;
                }
            }
            session.report.remote_entities = session
                .templates
                .keys()
                .filter(|id| crate::services::find_entity(world, id).is_some())
                .count();
        }
        _ => {}
    }
    Ok(())
}

fn server_event(
    world: &mut World,
    report: &mut NetworkStatus,
    server: &mut Server,
    event: ServerEvent,
) -> Result<()> {
    match event {
        ServerEvent::Authenticated(peer_id) => emit(
            world,
            "network.authenticated",
            None,
            serde_json::json!({"peer_id":peer_id}),
        )?,
        ServerEvent::Connected(peer_id) => emit(
            world,
            "network.connected",
            None,
            serde_json::json!({"peer_id":peer_id}),
        )?,
        ServerEvent::Disconnected { peer_id, reason } => {
            report.last_error = Some(reason.clone());
            emit(
                world,
                "network.disconnected",
                None,
                serde_json::json!({"peer_id":peer_id,"reason":reason}),
            )?;
        }
        ServerEvent::Input { peer_id, command } => {
            let target = crate::services::find_entity(world, &command.entity_id);
            // A callback may have despawned/replaced a previously authorized entity.
            if target.is_some_and(|entity| {
                world
                    .get::<NetworkReplica>(entity)
                    .is_some_and(|r| r.authority == ReplicaAuthority::Server)
            }) {
                report.accepted_inputs = report.accepted_inputs.saturating_add(1);
                emit(
                    world,
                    "network.input",
                    target,
                    serde_json::json!({"peer_id":peer_id,"tick":command.tick,"entity_id":command.entity_id,"movement":command.movement,"buttons":command.buttons}),
                )?;
            } else {
                report.rejected_inputs = report.rejected_inputs.saturating_add(1);
                server.revoke_owner(&command.entity_id);
                emit(
                    world,
                    "network.input_rejected",
                    None,
                    serde_json::json!({"peer_id":peer_id,"reason":"replica no longer exists"}),
                )?;
            }
        }
        ServerEvent::InputRejected { peer_id, reason } => {
            report.rejected_inputs = report.rejected_inputs.saturating_add(1);
            emit(
                world,
                "network.input_rejected",
                None,
                serde_json::json!({"peer_id":peer_id,"reason":reason}),
            )?;
        }
    }
    Ok(())
}

fn client_event(
    world: &mut World,
    report: &mut NetworkStatus,
    snapshot_age_ticks: &mut f64,
    event: ClientEvent,
) -> Result<()> {
    match event {
        ClientEvent::Authenticated(peer_id) => emit(
            world,
            "network.authenticated",
            None,
            serde_json::json!({"peer_id":peer_id}),
        )?,
        ClientEvent::Connected(peer_id) => emit(
            world,
            "network.connected",
            None,
            serde_json::json!({"peer_id":peer_id}),
        )?,
        ClientEvent::Disconnected(reason) => {
            report.last_error = Some(reason.clone());
            emit(
                world,
                "network.disconnected",
                None,
                serde_json::json!({"reason":reason}),
            )?;
        }
        ClientEvent::Snapshot(tick) => {
            report.latest_snapshot_tick = Some(tick);
            *snapshot_age_ticks = 0.0;
            emit(
                world,
                "network.snapshot",
                None,
                serde_json::json!({"tick":tick}),
            )?;
        }
    }
    Ok(())
}

fn apply_remote(
    world: &mut World,
    templates: &BTreeMap<String, SceneEntity>,
    snapshot: &Snapshot,
) -> Result<()> {
    // Validate every affected pose/owner before removing or moving any entity.
    for id in templates.keys() {
        if let Some(entity) = crate::services::find_entity(world, id) {
            if !is_remote_replica(world, entity) {
                return Err(error("Remote template ID now belongs to a local entity"));
            }
            validate_replica(world, entity)?;
        }
    }
    for remote in &snapshot.entities {
        if templates.contains_key(&remote.id) {
            crate::transforms::local_matrix(&Transform {
                position: remote.translation,
                rotation: remote.rotation,
                scale: remote.scale,
                ..Transform::default()
            })?;
        }
    }
    let present: BTreeSet<_> = snapshot.entities.iter().map(|e| e.id.as_str()).collect();
    for id in templates.keys() {
        if !present.contains(id.as_str())
            && let Some(entity) = crate::services::find_entity(world, id)
        {
            if !is_remote_replica(world, entity) {
                return Err(error("Remote template ID now belongs to a local entity"));
            }
            validate_replica(world, entity)?;
            world.despawn(entity);
            world.resource_mut::<EntityLookup>().0.remove(id);
        }
    }
    for remote in &snapshot.entities {
        let Some(template) = templates.get(&remote.id) else {
            continue;
        };
        let entity = if let Some(entity) = crate::services::find_entity(world, &remote.id) {
            if !is_remote_replica(world, entity) {
                return Err(error("Remote template ID now belongs to a local entity"));
            }
            validate_replica(world, entity)?;
            entity
        } else {
            let entity = crate::runtime::spawn(world, template);
            let project = world.resource::<ProjectResource>().0.clone();
            let mut scene: Scene = project.scene.clone();
            scene.entities = vec![template.clone()];
            crate::catalog::hydrate(world, &scene, &project.component_catalog)?;
            validate_replica(world, entity)?;
            entity
        };
        let transform = Transform {
            position: remote.translation,
            rotation: remote.rotation,
            scale: remote.scale,
            ..Transform::default()
        };
        crate::transforms::local_matrix(&transform)?;
        world
            .entity_mut(entity)
            .insert((transform, NetworkVelocity(remote.velocity)));
    }
    crate::refresh_world_transforms(world)
}

/// Publishes the server's replicas as the snapshot of `tick`.
pub(super) fn publish(world: &mut World, session: &mut NetworkSession, tick: u64) -> Result<()> {
    let Some(Endpoint::Server(server)) = session.endpoint.as_mut() else {
        return Ok(());
    };
    let mut entities = Vec::new();
    for entity in crate::walk::with::<NetworkReplica>(world) {
        if !entity
            .get::<NetworkReplica>()
            .is_some_and(|r| r.authority == ReplicaAuthority::Server)
        {
            continue;
        }
        validate_replica(world, entity.id())?;
        let id = entity
            .get::<AuthoredId>()
            .ok_or_else(|| error("Replica lacks stable ID"))?
            .id
            .clone();
        let transform = entity
            .get::<Transform>()
            .ok_or_else(|| error("Replica lacks Transform"))?;
        crate::transforms::local_matrix(transform)?;
        let rotation = glam::Quat::from_array(transform.rotation)
            .normalize()
            .to_array();
        entities.push(EntitySnapshot {
            id,
            translation: transform.position,
            rotation,
            scale: transform.scale,
            velocity: entity
                .get::<NetworkVelocity>()
                .copied()
                .unwrap_or_default()
                .0,
        });
    }
    entities.sort_by(|a, b| a.id.cmp(&b.id));
    server
        .publish_snapshot(Snapshot { tick, entities })
        .map_err(transport)?;
    session.report.latest_snapshot_tick = Some(tick);
    Ok(())
}
