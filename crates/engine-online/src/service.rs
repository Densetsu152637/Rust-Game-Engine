//! The sans-IO online service: admission gate + lobby + matchmaking + token issuance.
//!
//! Feed it transport events (`on_connected`, `on_message`, `on_disconnected`, `tick`) with explicit
//! time and drain [`Action`]s to send or disconnect. It never touches a socket or a clock, so the
//! whole control plane is deterministic under test; [`crate::OnlineServer`] drives it over any
//! [`engine_network::MessageEndpoint`].
mod admission;
mod directory;
mod dispatch;
mod join;
mod queue;
mod tokens;

pub use directory::{InMemoryDirectory, PlayerDirectory};

use crate::{
    OnlineError,
    gate::{GateConfig, GateTimeout, Now, SessionGate},
    limiter::{FailureWindow, TokenBucket},
    limits::OnlineLimits,
    lobby::{Lobby, LobbyError},
    matchmaking::{Matchmaker, ModeRules},
    migration::{InMemoryMigrationState, MigrationState},
    protocol::{
        ClientBody, ClientEnvelope, ErrorCode, PROTOCOL_VERSION, ServerBody, ServerEnvelope,
        SessionId,
    },
    token::{CertFingerprint, Scope, TokenIssuer, TokenVerifier},
};
use engine_network::PeerId;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Debug)]
pub struct ServiceConfig {
    pub limits: OnlineLimits,
    /// Audience of the tokens that authenticate to this service.
    pub online_audience: String,
    /// Audience of the join tokens this service mints for game servers.
    pub game_audience: String,
    /// Audience of relay tokens; `None` disables `RequestRelayToken`.
    pub relay_audience: Option<String>,
    pub join_token_ttl_secs: u64,
    /// Lifetime of relay credentials. It is also the hard limit of the relay allocation made
    /// with the credential (refreshes cannot extend past it), so it should cover a match;
    /// clients request a new credential before it ends.
    pub relay_token_ttl_secs: u64,
    /// Consume connect-token nonces so a captured token cannot be replayed.
    pub connect_token_single_use: bool,
    pub modes: Vec<ModeRules>,
}
impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            limits: OnlineLimits::default(),
            online_audience: "engine-online".into(),
            game_audience: "engine-game".into(),
            relay_audience: None,
            join_token_ttl_secs: 120,
            relay_token_ttl_secs: 3600,
            connect_token_single_use: true,
            modes: crate::matchmaking::default_modes(),
        }
    }
}

/// Instruction for the transport driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Send { peer: PeerId, payload: Vec<u8> },
    Disconnect { peer: PeerId, reason: &'static str },
}

/// Nonsecret counters (safe to log).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServiceStats {
    pub requests: u64,
    pub auth_success: u64,
    pub auth_failures: u64,
    pub malformed: u64,
    pub rate_limited: u64,
    pub join_code_failures: u64,
    /// Windows in which failed guesses across the server reached
    /// `OnlineLimits::join_code_failures_global` (an alert signal; it blocks nobody).
    pub join_code_alarms: u64,
    pub sessions_created: u64,
    pub matches_formed: u64,
    pub tickets_expired: u64,
    pub forced_disconnects: u64,
}

struct PeerState {
    subject: String,
    fingerprint: CertFingerprint,
    bucket: TokenBucket,
    rate_violations: u32,
    malformed: u32,
    rtt_ms: Option<u32>,
}

pub struct OnlineService {
    cfg: ServiceConfig,
    gate: SessionGate,
    issuer: TokenIssuer,
    lobby: Lobby,
    matchmaker: Matchmaker,
    directory: Box<dyn PlayerDirectory>,
    peers: BTreeMap<PeerId, PeerState>,
    by_subject: BTreeMap<String, PeerId>,
    /// Failed join-code guesses per authenticated subject. Survives reconnects, so dropping and
    /// re-establishing the connection does not reset the allowance. Bounded.
    guessers: BTreeMap<String, FailureWindow>,
    /// Server-wide failed-guess count; telemetry only (see `join_code_failures_global`).
    global_code_failures: FailureWindow,
    next_match_ms: u64,
    actions: Vec<Action>,
    stats: ServiceStats,
}
impl OnlineService {
    /// `verifier` must trust the key that signs connect tokens (often `issuer`'s own key or an
    /// external identity provider's). Uses an empty in-memory directory and migration store.
    pub fn new(
        cfg: ServiceConfig,
        issuer: TokenIssuer,
        verifier: Arc<TokenVerifier>,
    ) -> Result<Self, OnlineError> {
        cfg.limits.validate()?;
        if cfg.join_token_ttl_secs == 0 || cfg.join_token_ttl_secs > issuer.max_lifetime_secs() {
            return Err(OnlineError::Invalid("join token lifetime"));
        }
        if cfg.relay_token_ttl_secs == 0 || cfg.relay_token_ttl_secs > issuer.max_lifetime_secs() {
            return Err(OnlineError::Invalid("relay token lifetime"));
        }
        let gate = SessionGate::new(
            GateConfig {
                audience: cfg.online_audience.clone(),
                auth_timeout_ms: cfg.limits.auth_timeout_ms,
                max_peers: cfg.limits.max_peers,
                single_use: cfg.connect_token_single_use,
                enforce_expiry: true,
            },
            verifier,
        );
        let matchmaker = Matchmaker::new(cfg.limits.clone(), cfg.modes.clone())
            .map_err(|_| OnlineError::Invalid("invalid matchmaking modes"))?;
        let migration = InMemoryMigrationState::new(
            cfg.limits.max_migration_state_bytes,
            cfg.limits.max_sessions,
        );
        Ok(Self {
            gate,
            lobby: Lobby::with_migration_state(cfg.limits.clone(), Box::new(migration)),
            matchmaker,
            directory: Box::new(InMemoryDirectory::new(
                cfg.limits.max_peers.saturating_mul(4),
            )),
            global_code_failures: FailureWindow::new(
                cfg.limits.join_code_failures_global,
                cfg.limits.join_code_window_ms,
            ),
            cfg,
            issuer,
            peers: BTreeMap::new(),
            by_subject: BTreeMap::new(),
            guessers: BTreeMap::new(),
            next_match_ms: 0,
            actions: Vec::new(),
            stats: ServiceStats::default(),
        })
    }
    pub fn with_directory(mut self, directory: Box<dyn PlayerDirectory>) -> Self {
        self.directory = directory;
        self
    }
    /// Replaces the host-migration state hook (call before any session exists).
    pub fn with_migration_state(mut self, state: Box<dyn MigrationState>) -> Self {
        self.lobby = Lobby::with_migration_state(self.cfg.limits.clone(), state);
        self
    }

    pub fn stats(&self) -> &ServiceStats {
        &self.stats
    }
    pub fn lobby(&self) -> &Lobby {
        &self.lobby
    }
    pub fn matchmaker(&self) -> &Matchmaker {
        &self.matchmaker
    }
    pub fn authenticated_peers(&self) -> usize {
        self.peers.len()
    }
    /// Subjects with a remembered failed-guess window (bounded by `max_tracked_guessers`).
    pub fn tracked_code_guessers(&self) -> usize {
        self.guessers.len()
    }
    pub fn tracked_peers(&self) -> usize {
        self.gate.len()
    }
    pub fn subject_of(&self, peer: PeerId) -> Option<&str> {
        self.peers.get(&peer).map(|p| p.subject.as_str())
    }
    pub fn authenticated_peer_ids(&self) -> Vec<PeerId> {
        self.peers.keys().copied().collect()
    }
    pub fn drain_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    // ----- transport events -------------------------------------------------------------

    /// The transport admitted `peer`. `fingerprint` is the SHA-256 of its TLS leaf certificate
    /// from [`crate::CertificateBinding::take`]; without it the peer is disconnected.
    pub fn on_connected(&mut self, peer: PeerId, fingerprint: Option<CertFingerprint>, now: Now) {
        if self
            .gate
            .peer_connected(peer, fingerprint, now.mono_ms)
            .is_err()
        {
            self.force_disconnect(peer, "certificate binding unavailable or service full");
        }
    }

    pub fn on_disconnected(&mut self, peer: PeerId, now: Now) {
        self.drop_peer(peer, now);
    }

    /// Handles one `Lane::SESSION` payload.
    pub fn on_message(&mut self, peer: PeerId, payload: &[u8], now: Now) {
        if let Some(why) = self.gate.timeout(peer, now) {
            self.expire_peer(peer, why, now);
            return;
        }
        let admitted = self.peers.contains_key(&peer);
        if !admitted && !self.gate.contains(peer) {
            // Already disconnected or never admitted: nothing to answer.
            return;
        }
        if admitted && !self.rate_allows(peer, now) {
            return;
        }
        let envelope = match ClientEnvelope::decode_keeping_id(payload, &self.cfg.limits) {
            Ok(envelope) => envelope,
            Err((error, id)) => return self.on_bad_message(peer, id, error, admitted, now),
        };
        self.stats.requests = self.stats.requests.saturating_add(1);
        let id = envelope.id;
        if !admitted {
            match envelope.body {
                ClientBody::Hello { token } => self.handle_hello(peer, id, &token, now),
                _ => self.reject(peer, id, ErrorCode::Unauthorized, "authenticate first", now),
            }
            return;
        }
        self.dispatch(peer, id, envelope.body, now);
        self.flush_lobby_events(now);
    }

    /// Periodic work: deadlines, token expiry, matchmaking. Call at least every few hundred ms.
    pub fn tick(&mut self, now: Now) {
        for (peer, why) in self.gate.expired(now) {
            self.expire_peer(peer, why, now);
        }
        if now.mono_ms >= self.next_match_ms {
            self.next_match_ms = now
                .mono_ms
                .saturating_add(self.cfg.limits.match_interval_ms);
            self.run_matchmaking(now);
        }
        self.flush_lobby_events(now);
    }

    /// Feeds the transport-measured RTT between the service and `peer` (used for host election).
    pub fn set_rtt(&mut self, peer: PeerId, rtt_ms: u32) {
        if let Some(state) = self.peers.get_mut(&peer) {
            state.rtt_ms = Some(rtt_ms);
            self.lobby.set_rtt(peer, rtt_ms);
        }
    }

    /// Operator hook: depose a session's host and elect another member.
    pub fn force_migrate(&mut self, session: SessionId, now: Now) -> Result<(), LobbyError> {
        let result = self.lobby.force_migrate(session);
        self.flush_lobby_events(now);
        result
    }

    // ----- plumbing ---------------------------------------------------------------------

    fn push_send(&mut self, peer: PeerId, id: u32, body: ServerBody) {
        let envelope = ServerEnvelope {
            v: PROTOCOL_VERSION,
            id,
            body,
        };
        match envelope.encode(&self.cfg.limits) {
            Ok(payload) => self.actions.push(Action::Send { peer, payload }),
            Err(_) => {
                // A response that cannot be encoded within the limits is an internal fault; the
                // request still gets a definite answer.
                let fallback = ServerEnvelope {
                    v: PROTOCOL_VERSION,
                    id,
                    body: ServerBody::Error {
                        code: ErrorCode::Internal,
                        message: "response too large".into(),
                    },
                };
                if let Ok(payload) = fallback.encode(&self.cfg.limits) {
                    self.actions.push(Action::Send { peer, payload });
                }
            }
        }
    }
    fn error(&mut self, peer: PeerId, id: u32, code: ErrorCode, message: &'static str) {
        self.push_send(
            peer,
            id,
            ServerBody::Error {
                code,
                message: message.into(),
            },
        );
    }
    fn expire_peer(&mut self, peer: PeerId, why: GateTimeout, now: Now) {
        let reason = match why {
            GateTimeout::NoToken => "no valid token before the deadline",
            GateTimeout::TokenExpired => "connect token expired",
        };
        self.drop_peer(peer, now);
        self.force_disconnect(peer, reason);
    }
    fn force_disconnect(&mut self, peer: PeerId, reason: &'static str) {
        self.stats.forced_disconnects = self.stats.forced_disconnects.saturating_add(1);
        self.actions.push(Action::Disconnect { peer, reason });
    }
    /// Sends an error, then removes the peer everywhere and asks the transport to close it.
    fn reject(&mut self, peer: PeerId, id: u32, code: ErrorCode, message: &'static str, now: Now) {
        self.error(peer, id, code, message);
        self.drop_peer(peer, now);
        self.force_disconnect(peer, message);
    }

    fn drop_peer(&mut self, peer: PeerId, now: Now) {
        self.gate.peer_gone(peer);
        if let Some(state) = self.peers.remove(&peer)
            && self.by_subject.get(&state.subject) == Some(&peer)
        {
            self.by_subject.remove(&state.subject);
        }
        self.matchmaker.peer_gone(peer);
        self.lobby.peer_gone(peer);
        self.flush_lobby_events(now);
    }

    fn flush_lobby_events(&mut self, now: Now) {
        for event in self.lobby.drain_events() {
            for recipient in event.recipients {
                if !self.peers.contains_key(&recipient) {
                    continue;
                }
                let mut body = event.body.clone();
                if let ServerBody::HostChanged {
                    session_id,
                    epoch,
                    join_token,
                    ..
                } = &mut body
                {
                    let scope = Scope::JoinSession {
                        session: *session_id,
                        epoch: *epoch,
                    };
                    *join_token = self
                        .mint(
                            recipient,
                            &self.cfg.game_audience,
                            *session_id,
                            scope,
                            self.cfg.join_token_ttl_secs,
                            now,
                        )
                        .ok();
                }
                self.push_send(recipient, 0, body);
            }
        }
    }
}
