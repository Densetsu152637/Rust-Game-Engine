//! Rate limiting, rejection of bad messages and authentication.
use super::{OnlineService, PeerState};
use crate::{
    gate::Now,
    limiter::TokenBucket,
    protocol::{Blob, ErrorCode, ProtocolError, ServerBody},
    token::Scope,
};
use engine_network::PeerId;

impl OnlineService {
    pub(super) fn rate_allows(&mut self, peer: PeerId, now: Now) -> bool {
        let limit = self.cfg.limits.max_rate_violations;
        let Some(state) = self.peers.get_mut(&peer) else {
            return false;
        };
        if state.bucket.allow(now.mono_ms) {
            return true;
        }
        state.rate_violations = state.rate_violations.saturating_add(1);
        let over = state.rate_violations >= limit;
        self.stats.rate_limited = self.stats.rate_limited.saturating_add(1);
        if over {
            self.reject(
                peer,
                0,
                ErrorCode::RateLimited,
                "request rate exceeded",
                now,
            );
        } else {
            self.error(peer, 0, ErrorCode::RateLimited, "slow down");
        }
        false
    }

    pub(super) fn on_bad_message(
        &mut self,
        peer: PeerId,
        id: u32,
        error: ProtocolError,
        admitted: bool,
        now: Now,
    ) {
        self.stats.malformed = self.stats.malformed.saturating_add(1);
        match error {
            ProtocolError::Version(_) => {
                self.reject(
                    peer,
                    id,
                    ErrorCode::Unsupported,
                    "unsupported protocol version",
                    now,
                );
            }
            ProtocolError::Oversized => {
                self.reject(peer, id, ErrorCode::BadRequest, "message too large", now);
            }
            ProtocolError::Malformed | ProtocolError::Invalid(_) if !admitted => {
                self.reject(peer, id, ErrorCode::BadRequest, "malformed message", now);
            }
            ProtocolError::Malformed | ProtocolError::Invalid(_) => {
                let limit = self.cfg.limits.max_malformed_messages;
                let strikes = self.peers.get_mut(&peer).map_or(limit, |state| {
                    state.malformed = state.malformed.saturating_add(1);
                    state.malformed
                });
                let message = match error {
                    ProtocolError::Invalid(why) => why,
                    _ => "malformed message",
                };
                if strikes >= limit {
                    self.reject(
                        peer,
                        id,
                        ErrorCode::BadRequest,
                        "too many malformed messages",
                        now,
                    );
                } else {
                    self.error(peer, id, ErrorCode::BadRequest, message);
                }
            }
        }
    }

    // ----- authentication ---------------------------------------------------------------

    pub(super) fn handle_hello(&mut self, peer: PeerId, id: u32, token: &Blob, now: Now) {
        let verified = self
            .gate
            .authenticate(peer, &token.0, &Scope::Connect, now)
            .map(|identity| {
                (
                    identity.subject.clone(),
                    identity.fingerprint,
                    identity.expires_at,
                )
            });
        let Ok((subject, fingerprint, expires_at)) = verified else {
            // One generic answer: the reason (expired, wrong certificate, replay...) is not an oracle.
            self.stats.auth_failures = self.stats.auth_failures.saturating_add(1);
            return self.reject(
                peer,
                id,
                ErrorCode::Unauthorized,
                "authentication failed",
                now,
            );
        };
        if self.directory.is_banned(&subject) {
            self.stats.auth_failures = self.stats.auth_failures.saturating_add(1);
            return self.reject(peer, id, ErrorCode::Forbidden, "account not permitted", now);
        }
        // The newest authenticated connection for a subject wins.
        if let Some(&old) = self.by_subject.get(&subject)
            && old != peer
        {
            self.drop_peer(old, now);
            self.force_disconnect(old, "replaced by a newer connection");
        }
        self.by_subject.insert(subject.clone(), peer);
        let limits = &self.cfg.limits;
        self.peers.entry(peer).or_insert_with(|| PeerState {
            subject: subject.clone(),
            fingerprint,
            bucket: TokenBucket::new(
                limits.requests_per_second,
                limits.request_burst,
                now.mono_ms,
            ),
            rate_violations: 0,
            malformed: 0,
            rtt_ms: None,
        });
        self.stats.auth_success = self.stats.auth_success.saturating_add(1);
        self.push_send(
            peer,
            id,
            ServerBody::HelloOk {
                subject,
                expires_at,
            },
        );
    }
}
