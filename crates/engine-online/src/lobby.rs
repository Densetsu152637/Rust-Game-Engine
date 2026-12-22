//! Lobby / session browser core (sans-IO). Peers are identified by transport [`PeerId`]; the
//! caller supplies the authenticated subject. Every operation validates ownership, epoch and
//! bounds; notifications accumulate in an outbox the caller drains with [`Lobby::drain_events`].
use crate::{
    limits::OnlineLimits,
    migration::{InMemoryMigrationState, MigrationState},
    protocol::{
        Attributes, Blob, Hosting, MemberView, ServerBody, SessionFilter, SessionId,
        SessionSummary, SessionView,
    },
};
use engine_network::PeerId;
use ring::{hmac, rand::SystemRandom};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
    ops::Bound,
};

mod admission;
mod codes;
mod departure;
mod invariants;
mod members;
#[cfg(test)]
mod tests;

/// Characters in a private join code: 16 symbols from a 32-letter alphabet (80 bits).
pub const CODE_LEN: usize = 16;
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
/// Session IDs are drawn uniformly from `1..=2^53-1`: unguessable across instances and runs
/// (a join token for one session must never name a session of another instance or of a previous
/// run) and exactly representable as a JSON number in JavaScript clients.
const MAX_SESSION_ID: u64 = (1 << 53) - 1;
const PAIR_LABEL: &[u8] = b"engine-online/pair-secret/v1\0";

/// Why a lobby operation was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LobbyError {
    /// Unknown session, not a member, wrong code, or a private session addressed by id.
    NotFound,
    /// Only the host may do this.
    Forbidden,
    /// The session has no free slot.
    Full,
    /// The operation clashes with the current membership.
    Conflict,
    /// A session or membership limit is reached.
    LimitExceeded,
    /// The request names an earlier host epoch.
    StaleEpoch,
    /// The host removed this subject from the session; the ban lasts as long as the session.
    Kicked,
    /// A value was refused; the text says which.
    Invalid(&'static str),
    /// The random generator failed or a counter or lookup was inconsistent.
    Internal,
}

/// The authenticated caller of a lobby operation.
#[derive(Clone, Debug)]
pub struct Actor {
    /// Transport peer of the caller.
    pub peer: PeerId,
    /// Authenticated player name.
    pub subject: String,
}

/// A notification and the peers it is for.
#[derive(Clone, Debug, PartialEq)]
pub struct LobbyEvent {
    /// Peers to notify.
    pub recipients: Vec<PeerId>,
    /// The notification.
    pub body: ServerBody,
}

/// One member of a matchmade session.
#[derive(Clone, Debug)]
pub struct MatchedMember {
    /// Transport peer of the member.
    pub peer: PeerId,
    /// Authenticated player name.
    pub subject: String,
    /// Team index in the match.
    pub team: u8,
    /// Opaque connectivity candidates.
    pub candidates: Vec<u8>,
    /// RTT to the service, if measured.
    pub rtt_ms: Option<u32>,
}
/// A session created by matchmaking.
#[derive(Clone, Debug)]
pub struct MatchedSession {
    /// Matchmaking mode.
    pub mode: String,
    /// Region chosen for the match.
    pub region: String,
    /// Who runs the game.
    pub hosting: Hosting,
    /// Players of the match.
    pub members: Vec<MatchedMember>,
}

/// What the service tells one member about another: the peer's candidates and the secret
/// only the two of them share, for authenticated hole punching.
#[derive(Clone)]
pub struct PairIntro {
    /// The other member's player name.
    pub peer: String,
    /// The other member's connectivity candidates.
    pub candidates: Option<Blob>,
    /// Derived by the server for exactly this pair and membership; keys the pair's punch session.
    pub punch_secret: [u8; 32],
    /// Whether the requester takes the controlling role (the host is always controlled,
    /// otherwise the later joiner controls), so the two sides always take opposite roles.
    pub controlling: bool,
}
impl fmt::Debug for PairIntro {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairIntro")
            .field("peer", &self.peer)
            .field("controlling", &self.controlling)
            .finish_non_exhaustive()
    }
}

struct Member {
    subject: String,
    ready: bool,
    candidates: Vec<u8>,
    join_seq: u64,
    rtt_ms: Option<u32>,
    team: Option<u8>,
    /// SHA-256 of the certificate the member's game server would present if it were host.
    game_fingerprint: Option<[u8; 32]>,
}
struct Session {
    name: String,
    mode: String,
    capacity: u16,
    private: bool,
    code: Option<[u8; CODE_LEN]>,
    hosting: Hosting,
    host: Option<PeerId>,
    epoch: u64,
    attributes: Attributes,
    members: BTreeMap<PeerId, Member>,
    /// Subjects the host removed, oldest first; bounded by `max_kicked_per_session`.
    kicked: VecDeque<String>,
}
impl Session {
    fn host_subject(&self) -> Option<String> {
        self.host
            .and_then(|h| self.members.get(&h))
            .map(|m| m.subject.clone())
    }
    fn member_view(&self, peer: PeerId, member: &Member) -> MemberView {
        MemberView {
            player: member.subject.clone(),
            ready: member.ready,
            host: self.host == Some(peer),
            team: member.team,
            candidates: blob(&member.candidates),
        }
    }
    fn code_text(&self) -> Option<String> {
        self.code
            .as_ref()
            .map(|c| c.iter().map(|&b| char::from(b)).collect())
    }
    fn host_fingerprint(&self) -> Option<Blob> {
        self.host
            .and_then(|h| self.members.get(&h))
            .and_then(|m| m.game_fingerprint)
            .map(|f| Blob(f.to_vec()))
    }
}
fn blob(bytes: &[u8]) -> Option<Blob> {
    (!bytes.is_empty()).then(|| Blob(bytes.to_vec()))
}

/// Sessions, their members and the pending notifications.
pub struct Lobby {
    limits: OnlineLimits,
    sessions: BTreeMap<SessionId, Session>,
    memberships: BTreeMap<PeerId, BTreeSet<SessionId>>,
    join_seq: u64,
    rng: SystemRandom,
    /// Secret behind per-pair punch secrets; `None` only if the OS RNG failed (pairing then
    /// fails closed).
    pair_key: Option<hmac::Key>,
    state: Box<dyn MigrationState>,
    events: Vec<LobbyEvent>,
}
impl Lobby {
    /// An empty lobby with an in-memory migration store.
    #[must_use]
    pub fn new(limits: OnlineLimits) -> Self {
        let state =
            InMemoryMigrationState::new(limits.max_migration_state_bytes, limits.max_sessions);
        Self::with_migration_state(limits, Box::new(state))
    }
    /// An empty lobby that keeps migration state in `state`.
    #[must_use]
    pub fn with_migration_state(limits: OnlineLimits, state: Box<dyn MigrationState>) -> Self {
        let rng = SystemRandom::new();
        let pair_key = hmac::Key::generate(hmac::HMAC_SHA256, &rng).ok();
        Self {
            limits,
            sessions: BTreeMap::new(),
            memberships: BTreeMap::new(),
            join_seq: 0,
            rng,
            pair_key,
            state,
            events: Vec::new(),
        }
    }

    /// Sessions that exist.
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }
    /// Whether `peer` is in `session`.
    pub fn is_member(&self, peer: PeerId, session: SessionId) -> bool {
        self.sessions
            .get(&session)
            .is_some_and(|s| s.members.contains_key(&peer))
    }
    /// Current host epoch of the session.
    pub fn epoch(&self, session: SessionId) -> Option<u64> {
        self.sessions.get(&session).map(|s| s.epoch)
    }
    /// Current host of the session, if it has a player host.
    pub fn host(&self, session: SessionId) -> Option<PeerId> {
        self.sessions.get(&session).and_then(|s| s.host)
    }
    /// Sessions `peer` is in.
    pub fn membership_count(&self, peer: PeerId) -> usize {
        self.memberships.get(&peer).map_or(0, BTreeSet::len)
    }
    /// Whether another session may be created.
    pub fn has_capacity_for_session(&self) -> bool {
        self.sessions.len() < self.limits.max_sessions
    }
    /// Members of a session as `(peer, subject)`, in peer order.
    pub fn members(&self, session: SessionId) -> Vec<(PeerId, String)> {
        self.sessions.get(&session).map_or_else(Vec::new, |s| {
            s.members
                .iter()
                .map(|(&p, m)| (p, m.subject.clone()))
                .collect()
        })
    }
    /// Takes the pending notifications.
    pub fn drain_events(&mut self) -> Vec<LobbyEvent> {
        std::mem::take(&mut self.events)
    }

    /// Session view for `viewer`; the join code is included only for the current host.
    pub fn view(&self, session: SessionId, viewer: Option<PeerId>) -> Option<SessionView> {
        let s = self.sessions.get(&session)?;
        Some(SessionView {
            id: session,
            name: s.name.clone(),
            mode: s.mode.clone(),
            capacity: s.capacity,
            private: s.private,
            hosting: s.hosting,
            epoch: s.epoch,
            host: s.host_subject(),
            host_fingerprint: s.host_fingerprint(),
            attributes: s.attributes.clone(),
            members: s
                .members
                .iter()
                .map(|(&p, m)| s.member_view(p, m))
                .collect(),
            code: if viewer.is_some() && viewer == s.host {
                s.code_text()
            } else {
                None
            },
        })
    }

    /// Public sessions in ascending ID order after `after`, at most `limit`, plus the cursor for
    /// the next page. Private sessions are never listed.
    pub fn list(
        &self,
        filter: &SessionFilter,
        after: Option<SessionId>,
        limit: usize,
    ) -> (Vec<SessionSummary>, Option<SessionId>) {
        let start = after.map_or(Bound::Unbounded, Bound::Excluded);
        let mut out = Vec::new();
        let mut more = false;
        for (&id, s) in self.sessions.range((start, Bound::Unbounded)) {
            if s.private
                || filter.mode.as_ref().is_some_and(|m| *m != s.mode)
                || filter
                    .name_prefix
                    .as_ref()
                    .is_some_and(|p| !s.name.starts_with(p.as_str()))
                || (filter.has_space && s.members.len() >= usize::from(s.capacity))
                || filter
                    .attributes
                    .iter()
                    .any(|(k, v)| s.attributes.get(k) != Some(v))
            {
                continue;
            }
            if out.len() == limit {
                more = true;
                break;
            }
            out.push(SessionSummary {
                id,
                name: s.name.clone(),
                mode: s.mode.clone(),
                capacity: s.capacity,
                members: s.members.len() as u16,
                hosting: s.hosting,
                host: s.host_subject(),
                attributes: s.attributes.clone(),
            });
        }
        let next = if more { out.last().map(|s| s.id) } else { None };
        (out, next)
    }
}
