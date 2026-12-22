//! Attaching a session to a runtime before it starts.
use super::{
    Endpoint, NetworkMode, NetworkReplica, NetworkSession, NetworkSettings, REPLICA_COMPONENT,
    ReplicaAuthority, delta, error, lane, replica::POSE_WRITERS, status::initial_report, transport,
};
use crate::{Result, SceneEntity, runtime::RuntimeHost};
use engine_network::{Client, MessageEndpoint, Server};
use std::{collections::BTreeMap, sync::Mutex};

/// Attach a caller-created TCP server; neither loading a scene nor reading metadata binds a
/// port. With `settings.mode == NetworkMode::Delta` the server is driven through its
/// [`MessageEndpoint`] lanes instead of the legacy snapshot event API.
///
/// # Errors
///
/// - `network.runtime.invalid` for invalid settings, a runtime that is running or already has a
///   session, or (delta mode) a replication schema that cannot be resolved.
/// - `network.transport` for invalid `settings.conditions`.
/// - `network.voice` for invalid voice settings.
/// - `network.replication` or `network.predict` when delta-mode server state cannot be built.
pub fn attach_server(
    runtime: &mut impl RuntimeHost,
    server: Server,
    settings: NetworkSettings,
) -> Result<()> {
    if settings.mode == NetworkMode::Delta {
        return attach_lane(runtime, Box::new(server), settings, true);
    }
    attach(runtime, Endpoint::Server(Box::new(server)), settings)
}
/// Attach a caller-created TCP client. Only locally authored Remote templates are eligible to
/// spawn.
///
/// # Errors
///
/// - `network.runtime.invalid` for invalid settings, a runtime that is running or already has a
///   session, a remote template that breaks the replica rules, or (delta mode) a replication
///   schema that cannot be resolved.
/// - `project.document.malformed` when an authored `engine.NetworkReplica` does not parse.
/// - `network.transport` for invalid `settings.conditions`.
/// - `network.voice` for invalid voice settings or a codec that cannot be created.
/// - `network.replication` when delta-mode client state cannot be built.
pub fn attach_client(
    runtime: &mut impl RuntimeHost,
    client: Client,
    settings: NetworkSettings,
) -> Result<()> {
    if settings.mode == NetworkMode::Delta {
        return attach_lane(runtime, Box::new(client), settings, false);
    }
    attach(runtime, Endpoint::Client(Box::new(client)), settings)
}
/// Attach any server [`MessageEndpoint`] (TCP, `QuicServer`, ...), optionally simulating
/// `settings.conditions`. Endpoint attachment always uses [`NetworkMode::Delta`].
///
/// # Errors
///
/// As the delta-mode cases of [`attach_server`].
pub fn attach_endpoint_server(
    runtime: &mut impl RuntimeHost,
    endpoint: Box<dyn MessageEndpoint + Send>,
    settings: NetworkSettings,
) -> Result<()> {
    attach_lane(runtime, endpoint, settings, true)
}
/// Attach any client [`MessageEndpoint`]; see [`attach_endpoint_server`].
///
/// # Errors
///
/// As the delta-mode cases of [`attach_client`].
pub fn attach_endpoint_client(
    runtime: &mut impl RuntimeHost,
    endpoint: Box<dyn MessageEndpoint + Send>,
    settings: NetworkSettings,
) -> Result<()> {
    attach_lane(runtime, endpoint, settings, false)
}

fn collect_templates(runtime: &impl RuntimeHost) -> Result<BTreeMap<String, SceneEntity>> {
    let mut templates = BTreeMap::new();
    for authored in &runtime.active_scene().entities {
        let replica = authored
            .components
            .custom
            .get(REPLICA_COMPONENT)
            .map(|v| serde_json::from_value::<NetworkReplica>(v.data.clone()))
            .transpose()?;
        if replica.is_some_and(|r| r.authority == ReplicaAuthority::Remote) {
            if authored.parent.is_some()
                || authored.components.transform.is_none()
                || authored.components.script.is_some()
                || POSE_WRITERS
                    .iter()
                    .any(|name| authored.components.custom.contains_key(*name))
                || runtime
                    .active_scene()
                    .entities
                    .iter()
                    .any(|child| child.parent.as_ref() == Some(&authored.id))
            {
                return Err(error(
                    "Remote templates require root Transform and no scripts, children or pose writers",
                ));
            }
            templates.insert(authored.id.clone(), authored.clone());
        }
    }
    Ok(templates)
}
fn check_attachable(runtime: &impl RuntimeHost, settings: &NetworkSettings) -> Result<()> {
    settings.validate()?;
    if runtime.running() || runtime.world().contains_resource::<NetworkSession>() {
        return Err(error("Attach one network session before runtime startup"));
    }
    Ok(())
}

fn attach(
    runtime: &mut impl RuntimeHost,
    endpoint: Endpoint,
    settings: NetworkSettings,
) -> Result<()> {
    check_attachable(runtime, &settings)?;
    let templates = if matches!(endpoint, Endpoint::Client(_)) {
        collect_templates(runtime)?
    } else {
        BTreeMap::new()
    };
    let (role, security) = match &endpoint {
        Endpoint::Server(server) => ("server", server.security()),
        Endpoint::Client(client) => ("client", client.security()),
        // Private: `attach_server` and `attach_client` pass only the two TCP variants.
        _ => unreachable!("legacy attach receives TCP endpoints only"),
    };
    runtime.world_mut().insert_resource(NetworkSession {
        endpoint: Some(endpoint),
        settings,
        templates,
        snapshot_age_ticks: 0.0,
        report: initial_report(role, security, NetworkMode::Snapshot),
        delta: None,
    });
    Ok(())
}

fn attach_lane(
    runtime: &mut impl RuntimeHost,
    endpoint: Box<dyn MessageEndpoint + Send>,
    settings: NetworkSettings,
    server: bool,
) -> Result<()> {
    check_attachable(runtime, &settings)?;
    let templates = if server {
        BTreeMap::new()
    } else {
        collect_templates(runtime)?
    };
    let lane = lane::LaneEndpoint::new(endpoint, settings.conditions.clone()).map_err(transport)?;
    let mut report = initial_report(
        if server { "server" } else { "client" },
        lane.security(),
        NetworkMode::Delta,
    );
    report.transport = Some(lane.transport());
    report.conditions.clone_from(&settings.conditions);
    let delta = delta::Delta::new(&settings, server)?;
    let lane = Mutex::new(lane);
    runtime.world_mut().insert_resource(NetworkSession {
        endpoint: Some(if server {
            Endpoint::LaneServer(lane)
        } else {
            Endpoint::LaneClient(lane)
        }),
        settings,
        templates,
        snapshot_age_ticks: 0.0,
        report,
        delta: Some(delta),
    });
    Ok(())
}
