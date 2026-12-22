//! Structural self-check of the lobby.
use super::Lobby;
use crate::protocol::Hosting;
use std::collections::BTreeSet;

impl Lobby {
    /// Structural self-check used by tests and fuzzing: returns the first violated invariant.
    ///
    /// # Errors
    ///
    /// A description of the first violated invariant.
    pub fn check_invariants(&self) -> Result<(), String> {
        if self.sessions.len() > self.limits.max_sessions {
            return Err("too many sessions".into());
        }
        let mut codes = BTreeSet::new();
        for (id, s) in &self.sessions {
            if s.members.is_empty() {
                return Err(format!("session {id} is empty"));
            }
            if s.members.len() > usize::from(s.capacity) {
                return Err(format!("session {id} over capacity"));
            }
            match (s.hosting, s.host) {
                (Hosting::Player, Some(h)) if s.members.contains_key(&h) => {}
                (Hosting::Dedicated, None) => {}
                _ => return Err(format!("session {id} has an invalid host")),
            }
            if let Some(code) = s.code
                && !codes.insert(code)
            {
                return Err(format!("duplicate code in session {id}"));
            }
            if s.kicked.len() > self.limits.max_kicked_per_session {
                return Err(format!("session {id} kick list unbounded"));
            }
            let mut subjects = BTreeSet::new();
            for (peer, m) in &s.members {
                if !subjects.insert(&m.subject) {
                    return Err(format!("duplicate subject in session {id}"));
                }
                if !self
                    .memberships
                    .get(peer)
                    .is_some_and(|set| set.contains(id))
                {
                    return Err(format!("membership index missing for peer {peer}"));
                }
            }
        }
        for (peer, set) in &self.memberships {
            if set.is_empty() || set.len() > self.limits.max_memberships_per_peer {
                return Err(format!("peer {peer} membership count"));
            }
            for id in set {
                if !self.is_member(*peer, *id) {
                    return Err(format!("stale membership {peer}/{id}"));
                }
            }
        }
        Ok(())
    }
}
