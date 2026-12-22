//! Explicit runtime attachment of network sessions.
//!
//! Two modes share one adapter. `Snapshot` is the original whole-snapshot replication over the
//! TCP `Server`/`Client` event API. `Delta` drives any [`MessageEndpoint`] (TCP, QUIC, optionally
//! under a [`NetworkConditions`] simulator) with `engine-net-replication` deltas, RPCs, input,
//! lag compensation and voice on the transport lanes. See `docs/networking.md`.
//!
//! [`MessageEndpoint`]: engine_network::MessageEndpoint
use crate::{EngineEvent, Result, SceneEntity};
use bevy_ecs::prelude::*;
use engine_network::{Client, Server};
use engine_project_core::networking::{components, settings};
use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
};

mod attach;
mod control;
mod delta;
mod inspect;
mod lagcomp;
mod lane;
mod registry;
mod replica;
mod snapshot;
mod status;
mod voice;

pub use attach::{attach_client, attach_endpoint_client, attach_endpoint_server, attach_server};
pub use control::{assign_owner, disconnect_peer, revoke_owner, send_input, set_conditions};
pub use delta::{
    ClientRpcTarget, DeltaCounters, LanePayload, RpcRecipient, is_prediction_payload,
    rpc_to_clients, rpc_to_server, send_lane_payload, set_peer_view, set_state, state,
    take_lane_payloads, view_tick,
};
/// Prediction toolkit (client prediction, rollback, prediction keys, lag compensation types).
/// See the recipe in `docs/networking.md`.
pub use engine_net_predict as predict;
/// Replication schema types for native extensions.
pub use engine_net_replication as replication;
/// Voice codec and routing types.
pub use engine_net_voice as voice_types;
pub use engine_network::NetworkConditions;
use engine_project_core::networking::errors::{error, transport, voice_error};
pub use engine_project_core::networking::{
    COMPONENT_NAMES, ConditionsConfig, HITBOXES_COMPONENT, HitboxShape, HitboxSpec,
    NetworkHitboxes, NetworkMode, NetworkReplica, NetworkReplication, NetworkSessionConfig,
    NetworkSessionSettings, NetworkSettings, NetworkVoice, REPLICA_COMPONENT,
    REPLICATION_COMPONENT, RelevanceRule, ReplicaAuthority, SESSION_COMPONENT, StateKind,
    StateProperty, VOICE_COMPONENT, VoiceCodecFactory, VoiceConfig, VoiceRoutingKind,
    VoiceSettings, descriptor, descriptors, validate_component, validate_scene,
};
pub use inspect::{inspect_report, inspect_scene};
pub use lagcomp::{
    LagCompStatus, LagHit, LagRaycast, LagRaycastResult, hitbox_pose_at,
    lag_compensated_overlap_sphere, lag_compensated_raycast,
};
pub use replica::{NetworkVelocity, is_remote_replica, register, validate, validate_replica};
pub(crate) use replica::{despawn_remote, spawn_remote};
use status::refresh_report;
pub use status::{NetworkStatus, PeerLinkStatus, ReplicationStatus};
pub use voice::{
    VoiceStatus, pull_voice, send_voice_frame, set_voice_channel, set_voice_muted,
    set_voice_speaking_allowed,
};

pub(crate) enum Endpoint {
    Server(Box<Server>),
    Client(Box<Client>),
    LaneServer(Mutex<lane::LaneEndpoint>),
    LaneClient(Mutex<lane::LaneEndpoint>),
}
/// The attached session, a world resource. Attach one with [`attach_server`],
/// [`attach_client`] or their endpoint forms.
#[derive(Resource)]
pub struct NetworkSession {
    pub(crate) endpoint: Option<Endpoint>,
    pub(crate) settings: NetworkSettings,
    templates: BTreeMap<String, SceneEntity>,
    snapshot_age_ticks: f64,
    pub(crate) report: NetworkStatus,
    pub(crate) delta: Option<delta::Delta>,
}
impl NetworkSession {
    /// The latest status report.
    #[must_use]
    pub fn status(&self) -> &NetworkStatus {
        &self.report
    }
}
fn lane_mut(endpoint: &mut Option<Endpoint>) -> Option<&mut lane::LaneEndpoint> {
    match endpoint {
        Some(Endpoint::LaneServer(l) | Endpoint::LaneClient(l)) => {
            Some(l.get_mut().unwrap_or_else(PoisonError::into_inner))
        }
        _ => None,
    }
}
/// Session protocols currently identify entities within one scene only.
#[must_use]
pub fn is_attached(world: &World) -> bool {
    world
        .get_resource::<NetworkSession>()
        .is_some_and(|session| session.endpoint.is_some())
}
/// Close sockets before changing scenes; the final status report remains inspectable.
pub fn detach(world: &mut World) {
    shutdown(world);
}
/// A copy of the session's status report, or `None` without a session.
#[must_use]
pub fn status(world: &World) -> Option<NetworkStatus> {
    world
        .get_resource::<NetworkSession>()
        .map(|session| session.report.clone())
}

fn emit(
    world: &mut World,
    name: &str,
    target: Option<Entity>,
    payload: serde_json::Value,
) -> Result<()> {
    crate::emit_event(
        world,
        EngineEvent {
            name: name.into(),
            source: None,
            target,
            payload,
        },
    )
}
fn with_session(
    world: &mut World,
    operation: impl FnOnce(&mut World, &mut NetworkSession) -> Result<()>,
) -> Result<()> {
    let Some(mut session) = world.remove_resource::<NetworkSession>() else {
        return Ok(());
    };
    let result = operation(world, &mut session);
    if let Err(error) = &result {
        session.report.last_error = Some(error.to_string());
    }
    world.insert_resource(session);
    result
}

/// Delta mode: runs `step` against the lane endpoint. Returns `false` for legacy sessions.
fn lane_step(
    world: &mut World,
    session: &mut NetworkSession,
    step: impl FnOnce(&mut delta::Delta, &mut delta::Cx<'_>) -> Result<()>,
) -> Result<bool> {
    let NetworkSession {
        endpoint,
        settings,
        templates,
        report,
        delta,
        ..
    } = session;
    let (Some(ep), Some(d)) = (lane_mut(endpoint), delta.as_mut()) else {
        return Ok(false);
    };
    let mut cx = delta::Cx {
        world,
        ep,
        settings,
        report,
        templates,
    };
    step(d, &mut cx)?;
    Ok(true)
}

/// Runtime calls this before event dispatch and scripts, after component hydration.
/// Without a session it does nothing.
///
/// # Errors
///
/// A failed step is also recorded in the report's `last_error`.
///
/// - The errors of [`validate`].
/// - `network.transport` when polling or (snapshot client) the heartbeat fails.
/// - Snapshot mode: an `event.*` code when a network event cannot be queued.
/// - Client: `network.runtime.invalid` when a remote template ID now belongs to a local
///   entity, and the errors of hydrating a spawned template.
/// - Client: `scene.transform.invalid` for a non-finite or degenerate received pose, or when
///   refreshing world transforms finds an invalid transform or parent chain on any entity,
///   local ones included.
///
/// # Panics
///
/// On a client that has to spawn a remote replica, if the world lacks the `ProjectResource`
/// or `EntityLookup` resource. The `Runtime` of `engine-project` inserts both.
pub fn before_step(world: &mut World, dt: f32) -> Result<()> {
    with_session(world, |world, session| {
        validate(world)?;
        let handled = lane_step(world, session, |d, cx| {
            d.now_ms += f64::from(dt) * 1000.0;
            let now_ms = d.now_ms;
            let delta::Delta { ids, side, c, .. } = &mut *d;
            let mut pending = Vec::new();
            match side {
                delta::Side::Server(server) => {
                    server.before_step(ids, now_ms, &mut pending, c, cx)?;
                }
                delta::Side::Client(client) => {
                    client.before_step(ids, now_ms, dt, &mut pending, c, cx)?;
                }
            }
            for payload in pending {
                d.push_inbox(payload);
            }
            Ok(())
        })?;
        if handled {
            refresh_report(session);
            return Ok(());
        }
        snapshot::before_step(world, session, dt)
    })
}

/// Runtime calls after simulation so snapshots contain the authoritative final poses.
/// Without a server session it does nothing.
///
/// # Errors
///
/// A failed step is also recorded in the report's `last_error`.
///
/// - The errors of [`validate_replica`], and `network.runtime.invalid` for a server replica
///   without an authored ID or `Transform`, or (delta mode) with an ID over 128 bytes.
/// - `scene.transform.invalid` for a non-finite or degenerate transform.
/// - Delta mode: `network.replication` when the replication server rejects an entity.
/// - Snapshot mode: `network.transport` when the snapshot cannot be published.
pub fn after_step(world: &mut World, tick: u64) -> Result<()> {
    with_session(world, |world, session| {
        let handled = lane_step(world, session, |d, cx| {
            let delta::Delta { ids, side, c, .. } = d;
            if let delta::Side::Server(server) = side {
                server.after_step(ids, c, cx, tick)?;
            }
            Ok(())
        })?;
        if handled {
            refresh_report(session);
            return Ok(());
        }
        snapshot::publish(world, session, tick)
    })
}

/// Close sockets while retaining a report for MCP/headless diagnostics.
pub fn shutdown(world: &mut World) {
    if let Some(mut session) = world.get_resource_mut::<NetworkSession>() {
        session.endpoint = None;
        session.report.connected = false;
        session.report.peers.clear();
        session.report.links.clear();
        session.report.peer_count = 0;
        session.report.pending_peers = 0;
        session.report.peer_id = None;
    }
}
