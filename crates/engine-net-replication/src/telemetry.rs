//! Nonsecret counters safe for logs, reports and MCP output. They contain no property values,
//! entity contents or credentials.
use engine_network::PeerId;
use serde::Serialize;
use std::collections::BTreeMap;

/// Why a client-to-server RPC was refused. Soft failures never disconnect the peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[non_exhaustive]
pub enum RpcRejectReason {
    /// No RPC has the given id.
    UnknownRpc,
    /// The RPC is not client-to-server.
    WrongDirection,
    /// The call exceeded its rate limit.
    RateLimited,
    /// The target entity does not exist or is not visible to the caller.
    UnknownEntity,
    /// An entity RPC arrived without a target.
    MissingTarget,
    /// A non-entity RPC named a target.
    UnexpectedTarget,
    /// The RPC requires ownership the caller does not have.
    NotOwner,
    /// Argument count, type, length or finiteness check failed.
    BadArgs,
}

impl RpcRejectReason {
    /// Stable snake_case name used as a telemetry key.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownRpc => "unknown_rpc",
            Self::WrongDirection => "wrong_direction",
            Self::RateLimited => "rate_limited",
            Self::UnknownEntity => "unknown_entity",
            Self::MissingTarget => "missing_target",
            Self::UnexpectedTarget => "unexpected_target",
            Self::NotOwner => "not_owner",
            Self::BadArgs => "bad_args",
        }
    }
}

/// Per-peer replication counters. `*_tick` fields describe the most recent `build` call.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PeerTelemetry {
    /// Peer these counters belong to.
    pub peer: PeerId,
    /// Tick of the last `build`.
    pub tick: u32,
    /// Payload bytes built in the last tick.
    pub bytes_tick: usize,
    /// Packets built in the last tick.
    pub packets_tick: usize,
    /// Payload bytes built in total.
    pub bytes_total: u64,
    /// Packets built in total.
    pub packets_total: u64,
    /// Entities relevant to the peer this tick.
    pub entities_relevant: usize,
    /// Entities with at least one block placed this tick.
    pub entities_sent: usize,
    /// Entities with pending work that did not fit the budget this tick.
    pub entities_deferred: usize,
    /// Cumulative bytes of spawn (full-state) blocks.
    pub full_state_bytes_total: u64,
    /// Cumulative bytes of update (delta) blocks.
    pub delta_bytes_total: u64,
    /// Cumulative estimate of what a protocol that resent every relevant entity in full each
    /// tick would have cost.
    pub snapshot_equivalent_bytes_total: u64,
    /// Snapshot-equivalent bytes divided by bytes actually sent (0 until anything was sent).
    pub compression_ratio: f32,
    /// Packets sent and not yet acknowledged or declared lost.
    pub unacked_packets: usize,
    /// Sequence numbers between the newest sent packet and the newest acknowledged one.
    pub ack_lag_packets: u32,
    /// Ticks since the oldest unacknowledged packet was built.
    pub oldest_unacked_age_ticks: u32,
    /// Packets the peer acknowledged.
    pub packets_acked: u64,
    /// Packets declared lost.
    pub packets_lost: u64,
    /// Blocks that could never fit `max_payload` (configuration error).
    pub oversize_blocks: u64,
    /// RPC calls received, valid or not.
    pub rpc_received: u64,
    /// RPC calls refused.
    pub rpc_rejected: u64,
    /// Refused calls by reason name.
    pub rpc_rejected_by_reason: BTreeMap<&'static str, u64>,
    /// Rejections counted above but not queued as `RpcRejected` because the peer already had
    /// its cap of rejection events pending.
    pub rpc_rejections_coalesced: u64,
    /// RPC packets refused with `ReplicationError::Backpressure` because the peer's reserved
    /// event share could not hold their calls.
    pub rpc_packets_refused: u64,
    /// Server-to-client RPC packets addressed to the peer.
    pub rpc_sent: u64,
}

impl PeerTelemetry {
    pub(crate) fn refresh_ratio(&mut self) {
        self.compression_ratio = if self.bytes_total == 0 {
            0.0
        } else {
            self.snapshot_equivalent_bytes_total as f32 / self.bytes_total as f32
        };
    }
}

/// Server-wide snapshot.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ServerTelemetry {
    /// Latest tick seen by the server.
    pub tick: u32,
    /// Live entities.
    pub entities: usize,
    /// Counters of every peer.
    pub peers: Vec<PeerTelemetry>,
    /// Always 0 on the server since event capacity is reserved per peer; kept for format
    /// compatibility. See `PeerTelemetry::rpc_packets_refused`.
    pub events_dropped: u64,
}

/// Client counters.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ClientTelemetry {
    /// State packets accepted.
    pub packets_received: u64,
    /// Packets refused.
    pub packets_rejected: u64,
    /// Accepted state packets that had already been applied.
    pub duplicate_packets: u64,
    /// Bytes passed to `receive`.
    pub bytes_received: u64,
    /// Live mirrored entities.
    pub entities: usize,
    /// Highest server tick seen.
    pub last_server_tick: u32,
    /// Updates skipped because their entity or component was unknown, stale or older than the
    /// state already applied (expected under reordering).
    pub stale_blocks: u64,
    /// RPC calls received.
    pub rpc_received: u64,
    /// RPC calls ignored by the client.
    pub rpc_dropped: u64,
    /// Events discarded because the queue was full.
    pub events_dropped: u64,
}
