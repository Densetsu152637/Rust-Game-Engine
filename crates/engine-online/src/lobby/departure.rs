//! Leaving sessions (voluntarily or by disconnect) and host migration.
use super::{Lobby, LobbyError, LobbyEvent, blob};
use crate::{
    migration::{Candidate, elect_host},
    protocol::{Blob, Hosting, LeaveReason, ServerBody, SessionId},
};
use engine_network::PeerId;

impl Lobby {
    /// Removes `peer` from the session, migrating the host if needed.
    ///
    /// # Errors
    ///
    /// [`LobbyError::NotFound`] unless `peer` is a member of the session.
    pub fn leave(&mut self, peer: PeerId, session: SessionId) -> Result<(), LobbyError> {
        if !self.is_member(peer, session) {
            return Err(LobbyError::NotFound);
        }
        self.remove_member(session, peer, LeaveReason::Left);
        Ok(())
    }

    /// Removes the peer from every session (disconnect), migrating hosts as needed.
    pub fn peer_gone(&mut self, peer: PeerId) {
        let sessions: Vec<SessionId> = self
            .memberships
            .get(&peer)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        for session in sessions {
            self.remove_member(session, peer, LeaveReason::Disconnected);
        }
        self.memberships.remove(&peer);
    }

    pub(super) fn remove_member(&mut self, id: SessionId, peer: PeerId, reason: LeaveReason) {
        let Some(session) = self.sessions.get_mut(&id) else {
            return;
        };
        let Some(member) = session.members.remove(&peer) else {
            return;
        };
        if let Some(set) = self.memberships.get_mut(&peer) {
            set.remove(&id);
            if set.is_empty() {
                self.memberships.remove(&peer);
            }
        }
        if session.members.is_empty() {
            self.sessions.remove(&id);
            self.state.discard(id);
            return;
        }
        let was_host = session.host == Some(peer);
        let hosting = session.hosting;
        if was_host {
            session.host = None;
        }
        self.events.push(LobbyEvent {
            recipients: session.members.keys().copied().collect(),
            body: ServerBody::MemberLeft {
                session_id: id,
                player: member.subject,
                reason,
            },
        });
        if was_host && hosting == Hosting::Player {
            // Cannot fail: at least one member remains and none is excluded.
            let _ = self.migrate(id, None);
        }
    }

    /// Elects a new host, advances the epoch and notifies every member. `exclude` removes the
    /// outgoing host from the election when it is still connected.
    fn migrate(&mut self, id: SessionId, exclude: Option<PeerId>) -> Result<(), LobbyError> {
        let session = self.sessions.get_mut(&id).ok_or(LobbyError::NotFound)?;
        if session.hosting != Hosting::Player {
            return Err(LobbyError::Invalid("session has no player host"));
        }
        let candidates: Vec<Candidate> = session
            .members
            .iter()
            .filter(|(peer, _)| Some(**peer) != exclude)
            .map(|(&peer, m)| Candidate {
                peer,
                rtt_ms: m.rtt_ms,
                join_seq: m.join_seq,
            })
            .collect();
        let new_host = elect_host(&candidates).ok_or(LobbyError::Conflict)?;
        let epoch = session.epoch.checked_add(1).ok_or(LobbyError::Internal)?;
        session.epoch = epoch;
        session.host = Some(new_host);
        // The outgoing host (and anyone it shared the code with) must not keep a working code.
        let code = self.rotate_join_code(id);
        let session = self.sessions.get(&id).ok_or(LobbyError::NotFound)?;
        let host_member = session.members.get(&new_host).ok_or(LobbyError::Internal)?;
        let host_subject = host_member.subject.clone();
        let host_candidates = blob(&host_member.candidates);
        let host_fingerprint = session.host_fingerprint();
        let state = self.state.restore(id, epoch);
        for &peer in session.members.keys() {
            let you_are_host = peer == new_host;
            self.events.push(LobbyEvent {
                recipients: vec![peer],
                body: ServerBody::HostChanged {
                    session_id: id,
                    epoch,
                    host: host_subject.clone(),
                    you_are_host,
                    candidates: host_candidates.clone(),
                    host_fingerprint: host_fingerprint.clone(),
                    join_token: None,
                    state: if you_are_host {
                        state.clone().map(Blob)
                    } else {
                        None
                    },
                    code: if you_are_host { code.clone() } else { None },
                },
            });
        }
        Ok(())
    }

    /// Operator hook: depose the current host (for example an unresponsive one that is still
    /// connected) and elect another member. The deposed host stays a member at the old epoch,
    /// so its host-only requests fail with [`LobbyError::StaleEpoch`].
    ///
    /// # Errors
    ///
    /// [`LobbyError::NotFound`] for an unknown session; [`LobbyError::Invalid`] if it has no
    /// player host; [`LobbyError::Conflict`] if no other member can take over;
    /// [`LobbyError::Internal`] if the epoch would overflow or the new host cannot be read.
    pub fn force_migrate(&mut self, id: SessionId) -> Result<(), LobbyError> {
        let host = self.sessions.get(&id).ok_or(LobbyError::NotFound)?.host;
        self.migrate(id, host)
    }
}
