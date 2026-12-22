//! The nonsecret status report of a session.
use super::{
    DeltaCounters, LagCompStatus, NetworkConditions, NetworkMode, NetworkSession, VoiceStatus,
    delta, lane_mut, replication, voice,
};
use engine_network::{LinkStats, MessageEndpoint, PeerId, TransportKind, TransportSecurity};
use serde::Serialize;

/// One peer's transport counters.
#[derive(Clone, Debug, Serialize)]
pub struct PeerLinkStatus {
    /// The peer the counters belong to.
    pub peer_id: PeerId,
    /// Its transport counters.
    #[serde(flatten)]
    pub link: LinkStats,
}

/// Replication counters of a delta-mode session (bounded to `max_reported_peers` peers).
#[derive(Clone, Debug, Default, Serialize)]
pub struct ReplicationStatus {
    /// Schema hash as 16 hex digits; both ends must report the same value.
    pub schema_hash: String,
    /// The server's replication tick; on a client, the last server tick received.
    pub tick: u32,
    /// Replicated entities held by this end.
    pub entities: usize,
    /// Server: telemetry per peer. Empty on a client.
    pub peers: Vec<replication::PeerTelemetry>,
    /// Server: whether `peers` was cut at `max_reported_peers`.
    pub peers_truncated: bool,
    /// Client: its replication telemetry. `None` on a server.
    pub client: Option<replication::ClientTelemetry>,
}

/// Status report of an attached session, kept after it shuts down.
#[derive(Clone, Debug, Serialize)]
pub struct NetworkStatus {
    /// `"server"` or `"client"`.
    pub role: String,
    /// The endpoint's transport security.
    pub security: TransportSecurity,
    /// Snapshot-mode server: connections still awaiting admission; otherwise 0.
    pub pending_peers: usize,
    /// Server: at least one peer is admitted. Client: the link to the server is up.
    pub connected: bool,
    /// Snapshot-mode client: the peer ID the server assigned; otherwise `None`.
    pub peer_id: Option<PeerId>,
    /// Connected peers. Empty on a snapshot-mode client; delta mode lists at most
    /// `max_reported_peers`.
    pub peers: Vec<PeerId>,
    /// Client: tick of the latest server state received. Snapshot-mode server: tick of the
    /// last published snapshot. `None` on a delta-mode server.
    pub latest_snapshot_tick: Option<u64>,
    /// Server: input commands accepted.
    pub accepted_inputs: u64,
    /// Server: input commands rejected.
    pub rejected_inputs: u64,
    /// Client: authored remote templates whose entity currently exists.
    pub remote_entities: usize,
    /// The latest disconnect reason or step error.
    pub last_error: Option<String>,
    /// The replication mode of the session.
    pub mode: NetworkMode,
    /// `None` in snapshot mode over the legacy TCP event API.
    pub transport: Option<TransportKind>,
    /// Active link simulation (delta mode).
    pub conditions: Option<NetworkConditions>,
    /// Delta mode: number of connected peers, not truncated; 0 in snapshot mode.
    pub peer_count: usize,
    /// Delta mode: transport counters of at most `max_reported_peers` peers.
    pub links: Vec<PeerLinkStatus>,
    /// Delta mode: replication counters.
    pub replication: Option<ReplicationStatus>,
    /// Delta mode: RPC, packet and entity counters.
    pub counters: Option<DeltaCounters>,
    /// Delta mode with voice enabled: voice counters.
    pub voice: Option<VoiceStatus>,
    /// Delta-mode server: lag-compensation counters.
    pub lag_comp: Option<LagCompStatus>,
}

pub(super) fn initial_report(
    role: &str,
    security: TransportSecurity,
    mode: NetworkMode,
) -> NetworkStatus {
    NetworkStatus {
        role: role.into(),
        security,
        pending_peers: 0,
        connected: false,
        peer_id: None,
        peers: vec![],
        latest_snapshot_tick: None,
        accepted_inputs: 0,
        rejected_inputs: 0,
        remote_entities: 0,
        last_error: None,
        mode,
        transport: None,
        conditions: None,
        peer_count: 0,
        links: vec![],
        replication: None,
        counters: None,
        voice: None,
        lag_comp: None,
    }
}

/// Fills the report from the endpoint and replication state (bounded by `max_reported_peers`).
pub(super) fn refresh_report(session: &mut NetworkSession) {
    let NetworkSession {
        endpoint,
        settings,
        report,
        delta,
        ..
    } = session;
    let (Some(ep), Some(d)) = (lane_mut(endpoint), delta.as_mut()) else {
        return;
    };
    let cap = settings.max_reported_peers;
    let connected = ep.connected_peers();
    report.peer_count = connected.len();
    report.peers = connected.iter().copied().take(cap).collect();
    report.links = connected
        .iter()
        .take(cap)
        .filter_map(|p| {
            ep.stats(*p)
                .map(|link| PeerLinkStatus { peer_id: *p, link })
        })
        .collect();
    report.counters = Some(d.c.clone());
    let schema_hash = format!("{:016x}", d.registry.schema_hash());
    match &mut d.side {
        delta::Side::Server(server) => {
            let telemetry = server.rs.telemetry();
            report.replication = Some(ReplicationStatus {
                schema_hash,
                tick: telemetry.tick,
                entities: telemetry.entities,
                peers_truncated: telemetry.peers.len() > cap,
                peers: telemetry.peers.into_iter().take(cap).collect(),
                client: None,
            });
            report.voice = server.voice.as_ref().map(voice::ServerVoice::status);
            report.lag_comp = Some(server.lag.status.clone());
        }
        delta::Side::Client(client) => {
            let telemetry = client.rc.telemetry();
            report.replication = Some(ReplicationStatus {
                schema_hash,
                tick: telemetry.last_server_tick,
                entities: telemetry.entities,
                peers: vec![],
                peers_truncated: false,
                client: Some(telemetry),
            });
            report.voice = client.voice.as_mut().map(voice::ClientVoice::status);
        }
    }
}
