//! Operations by members and hosts of an existing session, each checked for membership, epoch
//! and role.
use super::{Lobby, LobbyError, LobbyEvent, PAIR_LABEL, PairIntro, Session, blob};
use crate::protocol::{Attributes, Blob, LeaveReason, ServerBody, SessionId};
use engine_network::PeerId;
use ring::hmac;

impl Lobby {
    fn member_session(&mut self, peer: PeerId, id: SessionId) -> Result<&mut Session, LobbyError> {
        let session = self.sessions.get_mut(&id).ok_or(LobbyError::NotFound)?;
        if !session.members.contains_key(&peer) {
            return Err(LobbyError::NotFound);
        }
        Ok(session)
    }
    /// Member, then epoch (so a deposed host learns why), then host check.
    fn host_session(
        &mut self,
        peer: PeerId,
        id: SessionId,
        epoch: u64,
    ) -> Result<&mut Session, LobbyError> {
        let session = self.member_session(peer, id)?;
        if epoch != session.epoch {
            return Err(LobbyError::StaleEpoch);
        }
        if session.host != Some(peer) {
            return Err(LobbyError::Forbidden);
        }
        Ok(session)
    }

    /// Sets the member's ready flag and tells the others.
    ///
    /// # Errors
    ///
    /// [`LobbyError::NotFound`] unless `peer` is a member of the session.
    pub fn set_ready(
        &mut self,
        peer: PeerId,
        id: SessionId,
        ready: bool,
    ) -> Result<(), LobbyError> {
        let session = self.member_session(peer, id)?;
        let member = session.members.get_mut(&peer).ok_or(LobbyError::NotFound)?;
        member.ready = ready;
        let player = member.subject.clone();
        let recipients: Vec<PeerId> = session
            .members
            .keys()
            .copied()
            .filter(|&p| p != peer)
            .collect();
        self.events.push(LobbyEvent {
            recipients,
            body: ServerBody::MemberReady {
                session_id: id,
                player,
                ready,
            },
        });
        Ok(())
    }

    /// Replaces the member's connectivity candidates and tells the others.
    ///
    /// # Errors
    ///
    /// [`LobbyError::Invalid`] above `max_candidates_bytes`; [`LobbyError::NotFound`] unless `peer` is a member of the session.
    pub fn set_candidates(
        &mut self,
        peer: PeerId,
        id: SessionId,
        candidates: &Blob,
    ) -> Result<(), LobbyError> {
        if candidates.0.len() > self.limits.max_candidates_bytes {
            return Err(LobbyError::Invalid("candidates size"));
        }
        let session = self.member_session(peer, id)?;
        let member = session.members.get_mut(&peer).ok_or(LobbyError::NotFound)?;
        member.candidates = candidates.0.clone();
        let player = member.subject.clone();
        let recipients: Vec<PeerId> = session
            .members
            .keys()
            .copied()
            .filter(|&p| p != peer)
            .collect();
        self.events.push(LobbyEvent {
            recipients,
            body: ServerBody::MemberCandidates {
                session_id: id,
                player,
                candidates: candidates.clone(),
            },
        });
        Ok(())
    }

    /// Host only: removes the member named `player`, bans the name and rotates the join code.
    ///
    /// # Errors
    ///
    /// [`LobbyError::NotFound`] unless `peer` is a member of the session;
    /// [`LobbyError::StaleEpoch`] for an old `epoch`; [`LobbyError::Forbidden`] if `peer` is not
    /// the host;
    /// [`LobbyError::NotFound`] if no member has that name; [`LobbyError::Invalid`] if the host
    /// names itself.
    pub fn kick(
        &mut self,
        peer: PeerId,
        id: SessionId,
        epoch: u64,
        player: &str,
    ) -> Result<(), LobbyError> {
        let max_kicked = self.limits.max_kicked_per_session;
        let session = self.host_session(peer, id, epoch)?;
        let target = session
            .members
            .iter()
            .find(|(_, m)| m.subject == player)
            .map(|(&p, _)| p)
            .ok_or(LobbyError::NotFound)?;
        if target == peer {
            return Err(LobbyError::Invalid("the host cannot kick itself"));
        }
        // Sticky: the subject cannot come back for as long as the session lives. The list is
        // bounded; past `max_kicked_per_session` the oldest ban is forgotten.
        if !session.kicked.iter().any(|kicked| kicked == player) {
            while session.kicked.len() >= max_kicked {
                session.kicked.pop_front();
            }
            session.kicked.push_back(player.to_owned());
        }
        self.events.push(LobbyEvent {
            recipients: vec![target],
            body: ServerBody::Kicked { session_id: id },
        });
        self.remove_member(id, target, LeaveReason::Kicked);
        // The kicked member may know the join code: rotate it and tell the host.
        if let Some(code) = self.rotate_join_code(id) {
            self.events.push(LobbyEvent {
                recipients: vec![peer],
                body: ServerBody::CodeChanged {
                    session_id: id,
                    epoch,
                    code,
                },
            });
        }
        Ok(())
    }

    /// Host only: replaces the private join code, so a code that leaked (or was shared with
    /// someone who should no longer join) stops working. Returns the new code.
    ///
    /// # Errors
    ///
    /// [`LobbyError::NotFound`] unless `peer` is a member of the session;
    /// [`LobbyError::StaleEpoch`] for an old `epoch`; [`LobbyError::Forbidden`] if `peer` is not
    /// the host;
    /// [`LobbyError::Invalid`] for a session without a join code; [`LobbyError::Internal`] if no
    /// new code could be generated, in which case the session is left without one.
    pub fn rotate_code(
        &mut self,
        peer: PeerId,
        id: SessionId,
        epoch: u64,
    ) -> Result<String, LobbyError> {
        let session = self.host_session(peer, id, epoch)?;
        if session.code.is_none() {
            return Err(LobbyError::Invalid("session has no join code"));
        }
        self.rotate_join_code(id).ok_or(LobbyError::Internal)
    }

    /// Records the SHA-256 of the certificate the member's game server presents when it hosts.
    /// Joiners pin the *current host's* fingerprint (session view, `HostChanged`), so a member
    /// can only ever vouch for itself; when the current host registers or changes it, the other
    /// members are told.
    ///
    /// # Errors
    ///
    /// [`LobbyError::NotFound`] unless `peer` is a member of the session.
    pub fn set_game_identity(
        &mut self,
        peer: PeerId,
        id: SessionId,
        fingerprint: [u8; 32],
    ) -> Result<(), LobbyError> {
        let session = self.member_session(peer, id)?;
        let member = session.members.get_mut(&peer).ok_or(LobbyError::NotFound)?;
        member.game_fingerprint = Some(fingerprint);
        if session.host == Some(peer) {
            let epoch = session.epoch;
            let recipients: Vec<PeerId> = session
                .members
                .keys()
                .copied()
                .filter(|&p| p != peer)
                .collect();
            self.events.push(LobbyEvent {
                recipients,
                body: ServerBody::HostIdentityChanged {
                    session_id: id,
                    epoch,
                    host_fingerprint: Blob(fingerprint.to_vec()),
                },
            });
        }
        Ok(())
    }

    /// Introduces `peer` to the member called `other` for NAT traversal: the other member's
    /// candidates plus a secret derived for exactly this pair (HMAC under a server-only key over
    /// the session and both members' subjects and join order), so only the two of them ever
    /// receive it and a rejoin yields a fresh one. Both sides obtain the same secret by asking.
    ///
    /// # Errors
    ///
    /// [`LobbyError::NotFound`] unless `peer` is a member of the session
    /// or if no member is called `other`; [`LobbyError::Invalid`] if `other` is the caller;
    /// [`LobbyError::Internal`] if the pairing key could not be generated at startup.
    pub fn pair_intro(
        &self,
        peer: PeerId,
        id: SessionId,
        other: &str,
    ) -> Result<PairIntro, LobbyError> {
        let session = self.sessions.get(&id).ok_or(LobbyError::NotFound)?;
        let me = session.members.get(&peer).ok_or(LobbyError::NotFound)?;
        let (other_peer, them) = session
            .members
            .iter()
            .find(|(_, m)| m.subject == other)
            .map(|(&p, m)| (p, m))
            .ok_or(LobbyError::NotFound)?;
        if other_peer == peer {
            return Err(LobbyError::Invalid("a member cannot pair with itself"));
        }
        let key = self.pair_key.as_ref().ok_or(LobbyError::Internal)?;
        let (first, second) = if me.join_seq < them.join_seq {
            (me, them)
        } else {
            (them, me)
        };
        let mut context = hmac::Context::with_key(key);
        context.update(PAIR_LABEL);
        context.update(&id.to_be_bytes());
        for member in [first, second] {
            context.update(&(member.subject.len() as u16).to_be_bytes());
            context.update(member.subject.as_bytes());
            context.update(&member.join_seq.to_be_bytes());
        }
        let mut punch_secret = [0u8; 32];
        punch_secret.copy_from_slice(context.sign().as_ref());
        let controlling = if session.host == Some(peer) {
            false
        } else if session.host == Some(other_peer) {
            true
        } else {
            me.join_seq > them.join_seq
        };
        Ok(PairIntro {
            peer: them.subject.clone(),
            candidates: blob(&them.candidates),
            punch_secret,
            controlling,
        })
    }

    /// Host only: replaces the session attributes (bounded by the protocol layer, not here) and
    /// tells every member.
    ///
    /// # Errors
    ///
    /// [`LobbyError::NotFound`] unless `peer` is a member of the session;
    /// [`LobbyError::StaleEpoch`] for an old `epoch`; [`LobbyError::Forbidden`] if `peer` is not
    /// the host.
    pub fn set_attributes(
        &mut self,
        peer: PeerId,
        id: SessionId,
        epoch: u64,
        attributes: &Attributes,
    ) -> Result<(), LobbyError> {
        let session = self.host_session(peer, id, epoch)?;
        session.attributes = attributes.clone();
        let recipients: Vec<PeerId> = session.members.keys().copied().collect();
        let epoch = session.epoch;
        self.events.push(LobbyEvent {
            recipients,
            body: ServerBody::AttributesChanged {
                session_id: id,
                epoch,
                attributes: attributes.clone(),
            },
        });
        Ok(())
    }

    /// Stores state from the current host (current epoch only) via the
    /// [`MigrationState`](crate::migration::MigrationState) hook.
    ///
    /// # Errors
    ///
    /// [`LobbyError::Invalid`] above `max_migration_state_bytes` or if the
    /// [`MigrationState`](crate::migration::MigrationState) rejects the bytes;
    /// [`LobbyError::NotFound`] unless `peer` is a member of the session;
    /// [`LobbyError::StaleEpoch`] for an old `epoch`; [`LobbyError::Forbidden`] if `peer` is not
    /// the host.
    pub fn upload_state(
        &mut self,
        peer: PeerId,
        id: SessionId,
        epoch: u64,
        bytes: &[u8],
    ) -> Result<(), LobbyError> {
        if bytes.len() > self.limits.max_migration_state_bytes {
            return Err(LobbyError::Invalid("state size"));
        }
        self.host_session(peer, id, epoch)?;
        if self.state.accept(id, epoch, bytes) {
            Ok(())
        } else {
            Err(LobbyError::Invalid("state rejected"))
        }
    }

    /// Records the transport-measured RTT between `peer` and the service for election.
    pub fn set_rtt(&mut self, peer: PeerId, rtt_ms: u32) {
        let Some(ids) = self.memberships.get(&peer) else {
            return;
        };
        for id in ids {
            if let Some(member) = self
                .sessions
                .get_mut(id)
                .and_then(|s| s.members.get_mut(&peer))
            {
                member.rtt_ms = Some(rtt_ms);
            }
        }
    }
}
