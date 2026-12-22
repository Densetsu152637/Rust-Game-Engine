//! Entering sessions: creation by a player or by matchmaking, and joining.
use super::{
    Actor, Lobby, LobbyError, LobbyEvent, MatchedSession, Member, Session, codes::normalize_code,
};
use crate::protocol::{
    Attributes, Blob, CreateSession, Hosting, JoinTarget, ServerBody, SessionId,
};
use engine_network::PeerId;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

impl Lobby {
    fn reserve_membership(&self, peer: PeerId) -> Result<(), LobbyError> {
        if self.membership_count(peer) >= self.limits.max_memberships_per_peer {
            return Err(LobbyError::LimitExceeded);
        }
        Ok(())
    }
    fn next_join_seq(&mut self) -> u64 {
        self.join_seq += 1;
        self.join_seq
    }

    /// Creates a session hosted by `who`. Name, attributes and candidates are stored as given;
    /// the protocol layer bounds them.
    ///
    /// # Errors
    ///
    /// [`LobbyError::Invalid`] for a capacity of 0 or above `max_capacity`;
    /// [`LobbyError::LimitExceeded`] at `max_sessions` or the caller's membership limit;
    /// [`LobbyError::Internal`] if no join code or session ID could be generated.
    pub fn create(&mut self, who: &Actor, spec: &CreateSession) -> Result<SessionId, LobbyError> {
        if spec.capacity == 0 || spec.capacity > self.limits.max_capacity {
            return Err(LobbyError::Invalid("capacity"));
        }
        if self.sessions.len() >= self.limits.max_sessions {
            return Err(LobbyError::LimitExceeded);
        }
        self.reserve_membership(who.peer)?;
        let code = if spec.private {
            Some(self.random_code()?)
        } else {
            None
        };
        let id = self.new_session_id()?;
        let join_seq = self.next_join_seq();
        let mut members = BTreeMap::new();
        members.insert(
            who.peer,
            Member {
                subject: who.subject.clone(),
                ready: false,
                candidates: spec
                    .candidates
                    .as_ref()
                    .map(|b| b.0.clone())
                    .unwrap_or_default(),
                join_seq,
                rtt_ms: None,
                team: None,
                game_fingerprint: None,
            },
        );
        self.sessions.insert(
            id,
            Session {
                name: spec.name.clone(),
                mode: spec.mode.clone(),
                capacity: spec.capacity,
                private: spec.private,
                code,
                hosting: Hosting::Player,
                host: Some(who.peer),
                epoch: 1,
                attributes: spec.attributes.clone(),
                members,
                kicked: VecDeque::new(),
            },
        );
        self.memberships.entry(who.peer).or_default().insert(id);
        Ok(id)
    }

    /// Creates a private, code-less session for matched players. Nothing is created unless every
    /// member can be admitted.
    ///
    /// # Errors
    ///
    /// [`LobbyError::Invalid`] for no members or more than `max_capacity`;
    /// [`LobbyError::LimitExceeded`] at `max_sessions` or a member's membership limit;
    /// [`LobbyError::Conflict`] if a peer appears twice; [`LobbyError::Internal`] if no session
    /// ID could be generated.
    pub fn create_matched(&mut self, matched: &MatchedSession) -> Result<SessionId, LobbyError> {
        let count = matched.members.len();
        if count == 0 || count > usize::from(self.limits.max_capacity) {
            return Err(LobbyError::Invalid("match size"));
        }
        if self.sessions.len() >= self.limits.max_sessions {
            return Err(LobbyError::LimitExceeded);
        }
        let mut peers = BTreeSet::new();
        for member in &matched.members {
            if !peers.insert(member.peer) {
                return Err(LobbyError::Conflict);
            }
            self.reserve_membership(member.peer)?;
        }
        let id = self.new_session_id()?;
        let host = match matched.hosting {
            Hosting::Dedicated => None,
            Hosting::Player => matched
                .members
                .iter()
                .enumerate()
                .min_by_key(|(index, m)| (m.rtt_ms.unwrap_or(u32::MAX), *index))
                .map(|(_, m)| m.peer),
        };
        let mut members = BTreeMap::new();
        for member in &matched.members {
            let join_seq = self.next_join_seq();
            members.insert(
                member.peer,
                Member {
                    subject: member.subject.clone(),
                    ready: false,
                    candidates: member.candidates.clone(),
                    join_seq,
                    rtt_ms: member.rtt_ms,
                    team: Some(member.team),
                    game_fingerprint: None,
                },
            );
            self.memberships.entry(member.peer).or_default().insert(id);
        }
        self.sessions.insert(
            id,
            Session {
                name: matched.mode.clone(),
                mode: matched.mode.clone(),
                capacity: count as u16,
                private: true,
                code: None,
                hosting: matched.hosting,
                host,
                epoch: 1,
                attributes: Attributes::from([("region".to_owned(), matched.region.clone())]),
                members,
                kicked: VecDeque::new(),
            },
        );
        Ok(id)
    }

    /// Adds `who` to a public session by ID or to any session by join code.
    ///
    /// # Errors
    ///
    /// [`LobbyError::NotFound`] for an unknown session or code or a private session addressed
    /// by ID; [`LobbyError::Kicked`] if the host removed the subject;
    /// [`LobbyError::LimitExceeded`] at the membership limit; [`LobbyError::Conflict`] if the
    /// peer or subject is already a member; [`LobbyError::Full`] without a free slot.
    pub fn join(
        &mut self,
        who: &Actor,
        target: &JoinTarget,
        candidates: Option<&Blob>,
    ) -> Result<SessionId, LobbyError> {
        let id = match target {
            JoinTarget::Id { session_id } => {
                let session = self.sessions.get(session_id).ok_or(LobbyError::NotFound)?;
                if session.private {
                    // Indistinguishable from a missing session: no existence oracle.
                    return Err(LobbyError::NotFound);
                }
                *session_id
            }
            JoinTarget::Code { code } => {
                let code = normalize_code(code).ok_or(LobbyError::NotFound)?;
                self.find_by_code(&code).ok_or(LobbyError::NotFound)?
            }
        };
        if self
            .sessions
            .get(&id)
            .is_some_and(|s| s.kicked.iter().any(|kicked| *kicked == who.subject))
        {
            return Err(LobbyError::Kicked);
        }
        self.reserve_membership(who.peer)?;
        let join_seq = self.next_join_seq();
        let session = self.sessions.get_mut(&id).ok_or(LobbyError::NotFound)?;
        if session.members.contains_key(&who.peer) {
            return Err(LobbyError::Conflict);
        }
        if session.members.len() >= usize::from(session.capacity) {
            return Err(LobbyError::Full);
        }
        if session.members.values().any(|m| m.subject == who.subject) {
            return Err(LobbyError::Conflict);
        }
        let recipients: Vec<PeerId> = session.members.keys().copied().collect();
        let member = Member {
            subject: who.subject.clone(),
            ready: false,
            candidates: candidates.map(|b| b.0.clone()).unwrap_or_default(),
            join_seq,
            rtt_ms: None,
            team: None,
            game_fingerprint: None,
        };
        let view = session.member_view(who.peer, &member);
        session.members.insert(who.peer, member);
        self.memberships.entry(who.peer).or_default().insert(id);
        self.events.push(LobbyEvent {
            recipients,
            body: ServerBody::MemberJoined {
                session_id: id,
                member: view,
            },
        });
        Ok(id)
    }
}
