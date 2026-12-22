//! Versioned, bounded, fail-closed control protocol carried on `Lane::SESSION`
//! (`Delivery::ReliableOrdered`, one JSON document per transport payload).
//!
//! JSON was chosen over a bespoke binary format for this control plane because the traffic is low
//! rate (rate-limited per peer), it must be inspectable and easy to implement from other
//! languages, and serde's derive with `deny_unknown_fields` gives strict, schema-checked parsing:
//! unknown fields, duplicate fields, wrong types, unknown variants and trailing data are all
//! rejected. Safety does not depend on the parser alone: the payload size is capped *before*
//! parsing (so no allocation exceeds the cap), `serde_json` bounds nesting depth, and every
//! decoded field is then re-validated against [`OnlineLimits`] before any state is touched.
//! Binary blobs (tokens, connectivity candidates, migration state) are base64url strings without
//! padding. Latency-critical gameplay traffic never uses this lane.
//!
//! ```text
//! {"v":1,"id":7,"body":{"type":"create_session","name":"Lobby","mode":"duel","capacity":4}}
//! ```
use crate::limits::OnlineLimits;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{collections::BTreeMap, fmt};

#[cfg(test)]
mod tests;
mod validate;

/// Version every envelope carries.
pub const PROTOCOL_VERSION: u16 = 1;
/// Identifier of a session.
pub type SessionId = u64;
/// Identifier of a matchmaking ticket.
pub type TicketId = u64;
/// Application key/value pairs of a session or ticket.
pub type Attributes = BTreeMap<String, String>;
/// Longest join code accepted on the wire (real codes are [`crate::lobby::CODE_LEN`] characters).
pub const MAX_CODE_BYTES: usize = 32;
const MAX_IDENT_BYTES: usize = 32;
/// Hard ceiling on ratings; keeps skill arithmetic far from overflow.
pub const MAX_RATING: i32 = 100_000;

/// Opaque bytes carried as base64url. `Debug` never prints the content (tokens travel in Blobs).
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Blob(pub Vec<u8>);
impl fmt::Debug for Blob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Blob({} bytes)", self.0.len())
    }
}
impl Serialize for Blob {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&URL_SAFE_NO_PAD.encode(&self.0))
    }
}
impl<'de> Deserialize<'de> for Blob {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        URL_SAFE_NO_PAD
            .decode(text.as_bytes())
            .map(Blob)
            .map_err(|_| serde::de::Error::custom("invalid base64url blob"))
    }
}

/// Who runs a session's authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hosting {
    /// A member hosts and the host migrates when it leaves.
    Player,
    /// A dedicated server runs the game; the session has no player host.
    Dedicated,
}

/// Parameters of a new session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSession {
    /// Display name.
    pub name: String,
    /// Game mode.
    pub mode: String,
    /// Most members.
    pub capacity: u16,
    /// Unlisted and joinable by code only.
    #[serde(default)]
    pub private: bool,
    /// Initial session attributes.
    #[serde(default)]
    pub attributes: Attributes,
    /// The creator's connectivity candidates (opaque; consumed by the NAT traversal layer).
    #[serde(default)]
    pub candidates: Option<Blob>,
}

/// Constraints of a session list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionFilter {
    /// Only this mode.
    #[serde(default)]
    pub mode: Option<String>,
    /// Exact-match attribute constraints.
    #[serde(default)]
    pub attributes: Attributes,
    /// Only sessions with a free slot.
    #[serde(default)]
    pub has_space: bool,
    /// Only names starting with this.
    #[serde(default)]
    pub name_prefix: Option<String>,
}

/// How a join names its session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
pub enum JoinTarget {
    /// Public sessions only.
    Id {
        /// The session to join.
        session_id: SessionId,
    },
    /// Private join code.
    Code {
        /// The code the host shared.
        code: String,
    },
}

/// A matchmaking request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TicketSpec {
    /// Mode to be matched in.
    pub mode: String,
    /// Home region.
    pub region: String,
    /// Skill rating. Servers with a [`crate::PlayerDirectory`] rating override this claim.
    pub rating: i32,
    /// Local players this connection represents (split-screen guests count toward team size).
    #[serde(default = "one")]
    pub party_size: u8,
    /// Values compared for the mode's `must_match` keys.
    #[serde(default)]
    pub attributes: Attributes,
    /// Measured latency to regions, in milliseconds.
    #[serde(default)]
    pub latencies: BTreeMap<String, u16>,
    /// Connectivity candidates, if any.
    #[serde(default)]
    pub candidates: Option<Blob>,
}
fn one() -> u8 {
    1
}

/// A request from a client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum ClientBody {
    /// First message: authenticates the connection.
    Hello {
        /// Connect token.
        token: Blob,
    },
    /// Creates a session.
    CreateSession(CreateSession),
    /// Lists public sessions.
    ListSessions {
        /// Which sessions to list.
        #[serde(default)]
        filter: SessionFilter,
        /// Cursor from the previous page.
        #[serde(default)]
        after: Option<SessionId>,
        /// Largest page wanted.
        limit: u16,
    },
    /// Joins a session.
    JoinSession {
        /// The session to join.
        target: JoinTarget,
        /// The joiner's connectivity candidates.
        #[serde(default)]
        candidates: Option<Blob>,
    },
    /// Leaves a session.
    LeaveSession {
        /// The session.
        session_id: SessionId,
    },
    /// Sets your ready flag.
    SetReady {
        /// The session.
        session_id: SessionId,
        /// Whether the member is ready.
        ready: bool,
    },
    /// Host only; `epoch` must equal the session's current epoch.
    Kick {
        /// The session.
        session_id: SessionId,
        /// Host epoch.
        epoch: u64,
        /// Player name of the member.
        player: String,
    },
    /// Host only; replaces all session attributes.
    SetAttributes {
        /// The session.
        session_id: SessionId,
        /// Host epoch.
        epoch: u64,
        /// Session attributes.
        attributes: Attributes,
    },
    /// Replaces your connectivity candidates.
    SetCandidates {
        /// The session.
        session_id: SessionId,
        /// New connectivity candidates.
        candidates: Blob,
    },
    /// Fresh join token for the game server (members only).
    RequestJoinToken {
        /// The session.
        session_id: SessionId,
    },
    /// Relay credential for the pair (you, `peer`): both must be members of the session. The
    /// credential names the channel derived from the session and the two subjects and the slot
    /// (A or B) fixed by subject order, so it cannot be used for any other pair or slot.
    /// Requires a configured relay audience.
    RequestRelayToken {
        /// The session.
        session_id: SessionId,
        /// Player name of the other member.
        peer: String,
    },
    /// Host only: replaces the private join code (the old one stops working).
    RotateCode {
        /// The session.
        session_id: SessionId,
        /// Host epoch.
        epoch: u64,
    },
    /// Registers the SHA-256 (32 bytes) of the certificate your game server presents when you
    /// are the session's host. Joiners pin the current host's fingerprint.
    SetGameIdentity {
        /// The session.
        session_id: SessionId,
        /// SHA-256 of the certificate.
        cert_sha256: Blob,
    },
    /// Introduces you to the member `peer` for NAT traversal: their candidates plus a punch
    /// secret derived for exactly your pair. Both sides obtain the same secret by asking.
    RequestPeerIntro {
        /// The session.
        session_id: SessionId,
        /// Player name of the other member.
        peer: String,
    },
    /// Host only: newest game state for host migration.
    UploadMigrationState {
        /// The session.
        session_id: SessionId,
        /// Host epoch.
        epoch: u64,
        /// Opaque game state.
        state: Blob,
    },
    /// Queues for matchmaking.
    EnqueueTicket(TicketSpec),
    /// Cancels your ticket.
    CancelTicket {
        /// Matchmaking ticket.
        ticket: TicketId,
    },
}

/// Machine-readable reason of [`ServerBody::Error`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorCode {
    /// The message is malformed or a value is out of range.
    BadRequest,
    /// Not authenticated, or authentication failed.
    Unauthorized,
    /// Not allowed for this member.
    Forbidden,
    /// No such thing, as far as the caller may know.
    NotFound,
    /// The session has no free slot.
    Full,
    /// Too many requests or guesses.
    RateLimited,
    /// A server limit is reached.
    LimitExceeded,
    /// Clashes with the current state.
    Conflict,
    /// The host epoch is out of date.
    StaleEpoch,
    /// The version or feature is not supported.
    Unsupported,
    /// The server failed.
    Internal,
}

/// Why a member left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LeaveReason {
    /// It asked to leave.
    Left,
    /// Its connection ended.
    Disconnected,
    /// The host removed it.
    Kicked,
}

/// What a [`ServerBody::Token`] is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    /// Joining the game server.
    Join,
    /// Using a relay channel.
    Relay,
}

/// A member as others see it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberView {
    /// Player name.
    pub player: String,
    /// Ready flag.
    pub ready: bool,
    /// Whether it is the host.
    pub host: bool,
    /// Team, in a matched session.
    pub team: Option<u8>,
    /// Connectivity candidates, if any.
    pub candidates: Option<Blob>,
}

/// A session as its members see it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionView {
    /// Session identifier.
    pub id: SessionId,
    /// Display name.
    pub name: String,
    /// Game mode.
    pub mode: String,
    /// Most members.
    pub capacity: u16,
    /// Unlisted and joinable by code only.
    pub private: bool,
    /// Who runs the game.
    pub hosting: Hosting,
    /// Host epoch; increments on every host change.
    pub epoch: u64,
    /// Player name of the host, if a member hosts.
    pub host: Option<String>,
    /// SHA-256 of the certificate the current host's game server presents, once the host
    /// registered it (`SetGameIdentity`). Joiners pin this value.
    #[serde(default)]
    pub host_fingerprint: Option<Blob>,
    /// Session attributes.
    pub attributes: Attributes,
    /// Current members.
    pub members: Vec<MemberView>,
    /// Private join code, shown only to the current host.
    pub code: Option<String>,
}

/// A public session in a list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSummary {
    /// Session identifier.
    pub id: SessionId,
    /// Display name.
    pub name: String,
    /// Game mode.
    pub mode: String,
    /// Most members.
    pub capacity: u16,
    /// Current member count.
    pub members: u16,
    /// Who runs the game.
    pub hosting: Hosting,
    /// Player name of the host, if a member hosts.
    pub host: Option<String>,
    /// Session attributes.
    pub attributes: Attributes,
}

/// A reply or notification from the server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum ServerBody {
    /// Authentication succeeded.
    HelloOk {
        /// The authenticated player.
        subject: String,
        /// Unix seconds at which the connect token expires.
        expires_at: u64,
    },
    /// The request failed.
    Error {
        /// Machine-readable reason.
        code: ErrorCode,
        /// Human-readable reason.
        message: String,
    },
    /// The request succeeded and there is nothing to return.
    Ack {},
    /// Answer to `CreateSession`.
    SessionCreated {
        /// The session.
        session: SessionView,
        /// Join token for the game server.
        join_token: Blob,
    },
    /// Answer to `ListSessions`.
    SessionList {
        /// The page.
        sessions: Vec<SessionSummary>,
        /// Cursor of the next page, if there is one.
        next: Option<SessionId>,
    },
    /// Answer to `JoinSession`.
    Joined {
        /// The session.
        session: SessionView,
        /// Join token for the game server.
        join_token: Blob,
    },
    /// Answer to `LeaveSession`.
    Left {
        /// The session.
        session_id: SessionId,
    },
    /// Answer to a token request.
    Token {
        /// The session.
        session_id: SessionId,
        /// What the token is for.
        kind: TokenKind,
        /// Host epoch.
        epoch: u64,
        /// The token.
        token: Blob,
    },
    /// Answer to `RotateCode`: the new join code.
    CodeRotated {
        /// The session.
        session_id: SessionId,
        /// Host epoch.
        epoch: u64,
        /// The new join code.
        code: String,
    },
    /// Answer to `RequestPeerIntro`. `punch_secret` (32 bytes) is known only to the two members
    /// of the pair and the service; `controlling` is the role you take when punching.
    PeerIntro {
        /// The session.
        session_id: SessionId,
        /// Player name of the other member.
        peer: String,
        /// Connectivity candidates, if any.
        candidates: Option<Blob>,
        /// Secret of the pair.
        punch_secret: Blob,
        /// Whether the receiver takes the controlling role.
        controlling: bool,
    },
    /// Answer to `EnqueueTicket`.
    TicketQueued {
        /// Matchmaking ticket.
        ticket: TicketId,
    },
    /// Answer to `CancelTicket`.
    TicketCancelled {
        /// Matchmaking ticket.
        ticket: TicketId,
    },
    // Notifications (envelope id 0).
    /// Someone joined your session.
    MemberJoined {
        /// The session.
        session_id: SessionId,
        /// The new member.
        member: MemberView,
    },
    /// A member left.
    MemberLeft {
        /// The session.
        session_id: SessionId,
        /// Player name of the member.
        player: String,
        /// Why the member left.
        reason: LeaveReason,
    },
    /// A member changed its ready flag.
    MemberReady {
        /// The session.
        session_id: SessionId,
        /// Player name of the member.
        player: String,
        /// Whether the member is ready.
        ready: bool,
    },
    /// A member changed its connectivity candidates.
    MemberCandidates {
        /// The session.
        session_id: SessionId,
        /// Player name of the member.
        player: String,
        /// The member's new connectivity candidates.
        candidates: Blob,
    },
    /// The host replaced the attributes.
    AttributesChanged {
        /// The session.
        session_id: SessionId,
        /// Host epoch.
        epoch: u64,
        /// Session attributes.
        attributes: Attributes,
    },
    /// The host changed. Carries a join token for the new epoch, the new host's registered game
    /// certificate fingerprint (if any) and, to the new host only, the newest migration state
    /// and the *rotated* join code (the old code stops working at every host change).
    HostChanged {
        /// The session.
        session_id: SessionId,
        /// Host epoch.
        epoch: u64,
        /// Player name of the new host.
        host: String,
        /// Whether the receiver is the new host.
        you_are_host: bool,
        /// The new host's connectivity candidates.
        candidates: Option<Blob>,
        /// The new host's registered certificate fingerprint.
        #[serde(default)]
        host_fingerprint: Option<Blob>,
        /// Join token for the new epoch; absent if it could not be issued.
        join_token: Option<Blob>,
        /// Newest migration state, sent to the new host only.
        state: Option<Blob>,
        /// New join code, sent to the new host only.
        code: Option<String>,
    },
    /// The current host registered or changed its game certificate fingerprint.
    HostIdentityChanged {
        /// The session.
        session_id: SessionId,
        /// Host epoch.
        epoch: u64,
        /// The host's certificate fingerprint.
        host_fingerprint: Blob,
    },
    /// To the host after a kick: the join code was rotated because the kicked member may
    /// have known it.
    CodeChanged {
        /// The session.
        session_id: SessionId,
        /// Host epoch.
        epoch: u64,
        /// The new join code.
        code: String,
    },
    /// You were removed by the host.
    Kicked {
        /// The session.
        session_id: SessionId,
    },
    /// Your ticket was matched into a session.
    MatchFound {
        /// Matchmaking ticket.
        ticket: TicketId,
        /// The session.
        session: SessionView,
        /// Join token for the game server.
        join_token: Blob,
    },
    /// Your ticket left the queue and no match is delivered for it.
    TicketExpired {
        /// Matchmaking ticket.
        ticket: TicketId,
        /// Why the ticket left the queue.
        reason: String,
    },
}

/// A versioned client message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientEnvelope {
    /// Protocol version.
    pub v: u16,
    /// Request ID, echoed by the reply.
    pub id: u32,
    /// The request.
    pub body: ClientBody,
}

/// `id` echoes the request; notifications use 0.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerEnvelope {
    /// Protocol version.
    pub v: u16,
    /// The request ID this answers, or 0.
    pub id: u32,
    /// The reply or notification.
    pub body: ServerBody,
}

/// Why a message could not be encoded or decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProtocolError {
    /// Longer than `max_message_bytes`.
    Oversized,
    /// Not a document of the schema, or serialization failed.
    Malformed,
    /// Unsupported protocol version.
    Version(u16),
    /// A field is out of bounds; the text names it.
    Invalid(&'static str),
}
impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Oversized => f.write_str("message exceeds the size limit"),
            Self::Malformed => f.write_str("malformed message"),
            Self::Version(v) => write!(f, "unsupported protocol version {v}"),
            Self::Invalid(why) => write!(f, "invalid message: {why}"),
        }
    }
}
impl std::error::Error for ProtocolError {}

impl ClientEnvelope {
    /// Serializes the message. Field bounds are not checked.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Oversized`] above `max_message_bytes`; [`ProtocolError::Malformed`] if
    /// serialization fails.
    pub fn encode(&self, limits: &OnlineLimits) -> Result<Vec<u8>, ProtocolError> {
        encode(self, limits.max_message_bytes)
    }
    /// Size cap, strict parse, version check, then field validation.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Oversized`], [`ProtocolError::Malformed`], [`ProtocolError::Version`] or
    /// [`ProtocolError::Invalid`], from the first check that fails.
    pub fn decode(payload: &[u8], limits: &OnlineLimits) -> Result<Self, ProtocolError> {
        Self::decode_keeping_id(payload, limits).map_err(|(error, _)| error)
    }
    /// Like [`decode`](Self::decode), but a failure after the envelope itself parsed also returns
    /// the request ID so the reply can echo it (0 when the ID is unknown).
    ///
    /// # Errors
    ///
    /// As [`decode`](Self::decode), paired with the request ID (0 for an oversized or malformed
    /// message).
    pub fn decode_keeping_id(
        payload: &[u8],
        limits: &OnlineLimits,
    ) -> Result<Self, (ProtocolError, u32)> {
        if payload.len() > limits.max_message_bytes {
            return Err((ProtocolError::Oversized, 0));
        }
        let envelope: Self =
            serde_json::from_slice(payload).map_err(|_| (ProtocolError::Malformed, 0))?;
        if envelope.v != PROTOCOL_VERSION {
            return Err((ProtocolError::Version(envelope.v), envelope.id));
        }
        envelope
            .body
            .validate(limits)
            .map_err(|why| (ProtocolError::Invalid(why), envelope.id))?;
        Ok(envelope)
    }
}
impl ServerEnvelope {
    /// Serializes the message.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Oversized`] above `max_message_bytes`; [`ProtocolError::Malformed`] if
    /// serialization fails.
    pub fn encode(&self, limits: &OnlineLimits) -> Result<Vec<u8>, ProtocolError> {
        encode(self, limits.max_message_bytes)
    }
    /// Size cap, strict parse and version check. Unlike client messages, field values are not
    /// validated further.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Oversized`], [`ProtocolError::Malformed`] or [`ProtocolError::Version`].
    pub fn decode(payload: &[u8], limits: &OnlineLimits) -> Result<Self, ProtocolError> {
        if payload.len() > limits.max_message_bytes {
            return Err(ProtocolError::Oversized);
        }
        let envelope: Self =
            serde_json::from_slice(payload).map_err(|_| ProtocolError::Malformed)?;
        if envelope.v != PROTOCOL_VERSION {
            return Err(ProtocolError::Version(envelope.v));
        }
        Ok(envelope)
    }
}
fn encode<T: Serialize>(value: &T, max: usize) -> Result<Vec<u8>, ProtocolError> {
    let bytes = serde_json::to_vec(value).map_err(|_| ProtocolError::Malformed)?;
    if bytes.len() > max {
        return Err(ProtocolError::Oversized);
    }
    Ok(bytes)
}
