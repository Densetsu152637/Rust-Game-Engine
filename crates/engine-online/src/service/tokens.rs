//! Join and relay tokens minted for session members.
use super::OnlineService;
use crate::{
    gate::Now,
    protocol::{Blob, ErrorCode, ServerBody, SessionId, TokenKind},
    relay::{relay_channel, relay_party},
    token::{Scope, TokenRequest},
};
use engine_network::PeerId;

impl OnlineService {
    pub(super) fn mint(
        &self,
        peer: PeerId,
        audience: &str,
        session: SessionId,
        scope: Scope,
        lifetime_secs: u64,
        now: Now,
    ) -> Result<Blob, ErrorCode> {
        let state = self.peers.get(&peer).ok_or(ErrorCode::Unauthorized)?;
        self.issuer
            .issue(
                &TokenRequest {
                    audience,
                    subject: &state.subject,
                    session: Some(session),
                    cert_sha256: state.fingerprint,
                    lifetime_secs,
                    scopes: vec![scope],
                },
                now.unix_secs,
            )
            .map(Blob)
            .map_err(|_| ErrorCode::Internal)
    }
    pub(super) fn join_token(
        &self,
        peer: PeerId,
        session: SessionId,
        now: Now,
    ) -> Result<Blob, ErrorCode> {
        let epoch = self.lobby.epoch(session).ok_or(ErrorCode::NotFound)?;
        self.mint(
            peer,
            &self.cfg.game_audience,
            session,
            Scope::JoinSession { session, epoch },
            self.cfg.join_token_ttl_secs,
            now,
        )
    }

    pub(super) fn handle_token_request(
        &mut self,
        peer: PeerId,
        id: u32,
        session: SessionId,
        kind: TokenKind,
        now: Now,
    ) {
        if !self.lobby.is_member(peer, session) {
            return self.error(peer, id, ErrorCode::NotFound, "not found");
        }
        let Some(epoch) = self.lobby.epoch(session) else {
            return self.error(peer, id, ErrorCode::NotFound, "not found");
        };
        match self.join_token(peer, session, now) {
            Ok(token) => self.push_send(
                peer,
                id,
                ServerBody::Token {
                    session_id: session,
                    kind,
                    epoch,
                    token,
                },
            ),
            Err(code) => self.error(peer, id, code, "could not issue a token"),
        }
    }

    /// Mints a relay credential for the pair (requester, `other`). Both must be members of the
    /// session; the credential carries the channel derived from the session and the two subjects
    /// and the slot fixed by subject order, so a member can never obtain a credential that
    /// reaches a channel it is not party to, or the other member's slot.
    pub(super) fn handle_relay_token_request(
        &mut self,
        peer: PeerId,
        id: u32,
        session: SessionId,
        other: &str,
        now: Now,
    ) {
        if !self.lobby.is_member(peer, session) {
            return self.error(peer, id, ErrorCode::NotFound, "not found");
        }
        let Some(epoch) = self.lobby.epoch(session) else {
            return self.error(peer, id, ErrorCode::NotFound, "not found");
        };
        let Some(audience) = self.cfg.relay_audience.clone() else {
            return self.error(peer, id, ErrorCode::Unsupported, "relay is not configured");
        };
        let Some(me) = self.subject_of(peer).map(str::to_owned) else {
            return self.error(peer, id, ErrorCode::Unauthorized, "authenticate first");
        };
        if me == other {
            return self.error(
                peer,
                id,
                ErrorCode::BadRequest,
                "name another member of the session",
            );
        }
        if !self
            .lobby
            .members(session)
            .iter()
            .any(|(_, subject)| subject == other)
        {
            return self.error(peer, id, ErrorCode::NotFound, "not found");
        }
        let scope = Scope::Relay {
            session,
            channel: relay_channel(session, &me, other),
            party: relay_party(&me, other),
        };
        match self.mint(
            peer,
            &audience,
            session,
            scope,
            self.cfg.relay_token_ttl_secs,
            now,
        ) {
            Ok(token) => self.push_send(
                peer,
                id,
                ServerBody::Token {
                    session_id: session,
                    kind: TokenKind::Relay,
                    epoch,
                    token,
                },
            ),
            Err(code) => self.error(peer, id, code, "could not issue a token"),
        }
    }
}
