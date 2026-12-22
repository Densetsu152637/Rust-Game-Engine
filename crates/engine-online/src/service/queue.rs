//! Matchmaking tickets: enqueue, form matches and expire.
use super::OnlineService;
use crate::{
    gate::Now,
    lobby::{Actor, MatchedMember, MatchedSession},
    matchmaking::MatchError,
    protocol::{ErrorCode, ServerBody, TicketId},
};
use engine_network::PeerId;

impl OnlineService {
    pub(super) fn handle_enqueue(
        &mut self,
        peer: PeerId,
        id: u32,
        actor: &Actor,
        mut spec: crate::protocol::TicketSpec,
        now: Now,
    ) {
        if self.lobby.membership_count(peer) >= self.cfg.limits.max_memberships_per_peer {
            return self.error(
                peer,
                id,
                ErrorCode::LimitExceeded,
                "leave your session first",
            );
        }
        if let Some(rating) = self.directory.rating(&actor.subject) {
            spec.rating = rating.clamp(0, crate::protocol::MAX_RATING);
        }
        let rtt = self.peers.get(&peer).and_then(|p| p.rtt_ms);
        match self
            .matchmaker
            .enqueue(peer, &actor.subject, &spec, rtt, now.mono_ms)
        {
            Ok(ticket) => self.push_send(peer, id, ServerBody::TicketQueued { ticket }),
            Err(MatchError::UnknownMode) => {
                self.error(peer, id, ErrorCode::BadRequest, "unknown mode")
            }
            Err(MatchError::QueueFull) => {
                self.error(
                    peer,
                    id,
                    ErrorCode::LimitExceeded,
                    "matchmaking queue is full",
                );
            }
            Err(MatchError::AlreadyQueued) => {
                self.error(peer, id, ErrorCode::Conflict, "already in the queue");
            }
            Err(MatchError::Invalid(why)) => self.error(peer, id, ErrorCode::BadRequest, why),
        }
    }

    // ----- matchmaking + lobby notifications ---------------------------------------------

    pub(super) fn run_matchmaking(&mut self, now: Now) {
        if self.matchmaker.is_empty() {
            return;
        }
        let output = self.matchmaker.tick(now.mono_ms);
        for ticket in output.expired {
            self.stats.tickets_expired = self.stats.tickets_expired.saturating_add(1);
            self.push_send(
                ticket.peer,
                0,
                ServerBody::TicketExpired {
                    ticket: ticket.id,
                    reason: "timeout".into(),
                },
            );
        }
        for found in output.matches {
            let mut members = Vec::new();
            let mut tickets: Vec<(PeerId, TicketId)> = Vec::new();
            for (team, group) in found.teams.iter().enumerate() {
                for ticket in group {
                    members.push(MatchedMember {
                        peer: ticket.peer,
                        subject: ticket.subject.clone(),
                        team: team as u8,
                        candidates: ticket.candidates.clone(),
                        // Prefer the freshest transport measurement over the one at enqueue time.
                        rtt_ms: self
                            .peers
                            .get(&ticket.peer)
                            .and_then(|p| p.rtt_ms)
                            .or(ticket.rtt_ms),
                    });
                    tickets.push((ticket.peer, ticket.id));
                }
            }
            let created = self.lobby.create_matched(&MatchedSession {
                mode: found.mode.clone(),
                region: found.region.clone(),
                hosting: found.hosting,
                members,
            });
            match created {
                Ok(session) => {
                    self.stats.matches_formed = self.stats.matches_formed.saturating_add(1);
                    self.stats.sessions_created = self.stats.sessions_created.saturating_add(1);
                    for (peer, ticket) in tickets {
                        let token = self.join_token(peer, session, now);
                        let view = self.lobby.view(session, Some(peer));
                        if let (Some(session), Ok(join_token)) = (view, token) {
                            self.push_send(
                                peer,
                                0,
                                ServerBody::MatchFound {
                                    ticket,
                                    session,
                                    join_token,
                                },
                            );
                        } else {
                            self.push_send(
                                peer,
                                0,
                                ServerBody::TicketExpired {
                                    ticket,
                                    reason: "token unavailable".into(),
                                },
                            );
                        }
                    }
                }
                Err(_) => {
                    for (peer, ticket) in tickets {
                        self.push_send(
                            peer,
                            0,
                            ServerBody::TicketExpired {
                                ticket,
                                reason: "match could not be created".into(),
                            },
                        );
                    }
                }
            }
        }
    }

    /// A peer that enters a lobby session leaves the matchmaking queue (it could not be placed
    /// in a matched session anyway while it holds the maximum number of memberships).
    pub(super) fn drop_ticket_for_session(&mut self, peer: PeerId) {
        if let Some(ticket) = self.matchmaker.peer_gone(peer) {
            self.push_send(
                peer,
                0,
                ServerBody::TicketExpired {
                    ticket: ticket.id,
                    reason: "joined a session".into(),
                },
            );
        }
    }
}
