//! Routing of authenticated requests to the lobby, tokens and matchmaking.
use super::OnlineService;
use crate::{
    gate::Now,
    lobby::{Actor, LobbyError},
    protocol::{Blob, ClientBody, CreateSession, ErrorCode, ServerBody, SessionId, TokenKind},
};
use engine_network::PeerId;

impl OnlineService {
    fn actor(&self, peer: PeerId) -> Option<Actor> {
        self.peers.get(&peer).map(|p| Actor {
            peer,
            subject: p.subject.clone(),
        })
    }

    pub(super) fn lobby_error(&mut self, peer: PeerId, id: u32, error: LobbyError) {
        let (code, message) = match error {
            LobbyError::NotFound => (ErrorCode::NotFound, "not found"),
            LobbyError::Forbidden => (ErrorCode::Forbidden, "host only"),
            LobbyError::Full => (ErrorCode::Full, "session is full"),
            LobbyError::Conflict => (ErrorCode::Conflict, "conflict"),
            LobbyError::LimitExceeded => (ErrorCode::LimitExceeded, "limit exceeded"),
            LobbyError::StaleEpoch => (ErrorCode::StaleEpoch, "stale host epoch"),
            LobbyError::Kicked => (ErrorCode::Forbidden, "removed from this session"),
            LobbyError::Invalid(why) => (ErrorCode::BadRequest, why),
            LobbyError::Internal => (ErrorCode::Internal, "internal error"),
        };
        self.error(peer, id, code, message);
    }

    /// Answers with the session view plus a join token, or with the error.
    pub(super) fn session_reply(
        &mut self,
        peer: PeerId,
        id: u32,
        session: SessionId,
        created: bool,
        now: Now,
    ) {
        let token = self.join_token(peer, session, now);
        let view = self.lobby.view(session, Some(peer));
        match (view, token) {
            (Some(session), Ok(join_token)) if created => {
                self.push_send(
                    peer,
                    id,
                    ServerBody::SessionCreated {
                        session,
                        join_token,
                    },
                );
            }
            (Some(session), Ok(join_token)) => {
                self.push_send(
                    peer,
                    id,
                    ServerBody::Joined {
                        session,
                        join_token,
                    },
                );
            }
            (_, Err(code)) => self.error(peer, id, code, "could not issue a join token"),
            (None, _) => self.error(peer, id, ErrorCode::NotFound, "not found"),
        }
    }

    pub(super) fn dispatch(&mut self, peer: PeerId, id: u32, body: ClientBody, now: Now) {
        let Some(actor) = self.actor(peer) else {
            return;
        };
        match body {
            ClientBody::Hello { token } => self.handle_hello(peer, id, &token, now),
            ClientBody::CreateSession(spec) => {
                self.handle_create_session(peer, id, &actor, &spec, now);
            }
            ClientBody::ListSessions {
                filter,
                after,
                limit,
            } => {
                let (sessions, next) = self.lobby.list(&filter, after, usize::from(limit));
                self.push_send(peer, id, ServerBody::SessionList { sessions, next });
            }
            ClientBody::JoinSession { target, candidates } => {
                self.handle_join(peer, id, &actor, &target, candidates.as_ref(), now);
            }
            ClientBody::LeaveSession { session_id } => match self.lobby.leave(peer, session_id) {
                Ok(()) => self.push_send(peer, id, ServerBody::Left { session_id }),
                Err(error) => self.lobby_error(peer, id, error),
            },
            ClientBody::SetReady { session_id, ready } => {
                let result = self.lobby.set_ready(peer, session_id, ready);
                self.ack(peer, id, result);
            }
            ClientBody::Kick {
                session_id,
                epoch,
                player,
            } => {
                let result = self.lobby.kick(peer, session_id, epoch, &player);
                self.ack(peer, id, result);
            }
            ClientBody::SetAttributes {
                session_id,
                epoch,
                attributes,
            } => {
                let result = self
                    .lobby
                    .set_attributes(peer, session_id, epoch, &attributes);
                self.ack(peer, id, result);
            }
            ClientBody::SetCandidates {
                session_id,
                candidates,
            } => {
                let result = self.lobby.set_candidates(peer, session_id, &candidates);
                self.ack(peer, id, result);
            }
            ClientBody::RequestJoinToken { session_id } => {
                self.handle_token_request(peer, id, session_id, TokenKind::Join, now);
            }
            ClientBody::RequestRelayToken {
                session_id,
                peer: other,
            } => self.handle_relay_token_request(peer, id, session_id, &other, now),
            ClientBody::RotateCode { session_id, epoch } => {
                self.handle_rotate_code(peer, id, session_id, epoch);
            }
            ClientBody::SetGameIdentity {
                session_id,
                cert_sha256,
            } => self.handle_set_game_identity(peer, id, session_id, &cert_sha256),
            ClientBody::RequestPeerIntro {
                session_id,
                peer: other,
            } => self.handle_peer_intro(peer, id, session_id, &other),
            ClientBody::UploadMigrationState {
                session_id,
                epoch,
                state,
            } => {
                let result = self.lobby.upload_state(peer, session_id, epoch, &state.0);
                self.ack(peer, id, result);
            }
            ClientBody::EnqueueTicket(spec) => self.handle_enqueue(peer, id, &actor, spec, now),
            ClientBody::CancelTicket { ticket } => {
                if self.matchmaker.cancel(peer, ticket) {
                    self.push_send(peer, id, ServerBody::TicketCancelled { ticket });
                } else {
                    self.error(peer, id, ErrorCode::NotFound, "not found");
                }
            }
        }
    }

    fn handle_create_session(
        &mut self,
        peer: PeerId,
        id: u32,
        actor: &Actor,
        spec: &CreateSession,
        now: Now,
    ) {
        match self.lobby.create(actor, spec) {
            Ok(session) => {
                self.stats.sessions_created = self.stats.sessions_created.saturating_add(1);
                self.drop_ticket_for_session(peer);
                self.session_reply(peer, id, session, true, now);
            }
            Err(error) => self.lobby_error(peer, id, error),
        }
    }

    fn handle_rotate_code(&mut self, peer: PeerId, id: u32, session_id: SessionId, epoch: u64) {
        match self.lobby.rotate_code(peer, session_id, epoch) {
            Ok(code) => self.push_send(
                peer,
                id,
                ServerBody::CodeRotated {
                    session_id,
                    epoch,
                    code,
                },
            ),
            Err(error) => self.lobby_error(peer, id, error),
        }
    }

    fn handle_set_game_identity(
        &mut self,
        peer: PeerId,
        id: u32,
        session_id: SessionId,
        cert_sha256: &Blob,
    ) {
        let result = <[u8; 32]>::try_from(cert_sha256.0.as_slice())
            .map_err(|_| LobbyError::Invalid("certificate fingerprint"))
            .and_then(|fingerprint| self.lobby.set_game_identity(peer, session_id, fingerprint));
        self.ack(peer, id, result);
    }

    fn handle_peer_intro(&mut self, peer: PeerId, id: u32, session_id: SessionId, other: &str) {
        match self.lobby.pair_intro(peer, session_id, other) {
            Ok(intro) => self.push_send(
                peer,
                id,
                ServerBody::PeerIntro {
                    session_id,
                    peer: intro.peer,
                    candidates: intro.candidates,
                    punch_secret: Blob(intro.punch_secret.to_vec()),
                    controlling: intro.controlling,
                },
            ),
            Err(error) => self.lobby_error(peer, id, error),
        }
    }

    fn ack(&mut self, peer: PeerId, id: u32, result: Result<(), LobbyError>) {
        match result {
            Ok(()) => self.push_send(peer, id, ServerBody::Ack {}),
            Err(error) => self.lobby_error(peer, id, error),
        }
    }
}
