//! Join codes and session IDs: unguessable generation, rotation and constant-time lookup.
use super::{ALPHABET, CODE_LEN, Lobby, LobbyError, MAX_SESSION_ID};
use crate::protocol::SessionId;
use ring::rand::SecureRandom;
use subtle::ConstantTimeEq;

impl Lobby {
    pub(super) fn random_code(&self) -> Result<[u8; CODE_LEN], LobbyError> {
        for _ in 0..8 {
            let mut raw = [0u8; CODE_LEN];
            self.rng.fill(&mut raw).map_err(|_| LobbyError::Internal)?;
            let code = raw.map(|b| ALPHABET[usize::from(b & 31)]);
            if !self.sessions.values().any(|s| s.code == Some(code)) {
                return Ok(code);
            }
        }
        Err(LobbyError::Internal)
    }

    /// A fresh unguessable session ID that is not in use.
    pub(super) fn new_session_id(&self) -> Result<SessionId, LobbyError> {
        for _ in 0..16 {
            let mut raw = [0u8; 8];
            self.rng.fill(&mut raw).map_err(|_| LobbyError::Internal)?;
            let id = u64::from_be_bytes(raw) & MAX_SESSION_ID;
            if id != 0 && !self.sessions.contains_key(&id) {
                return Ok(id);
            }
        }
        Err(LobbyError::Internal)
    }

    /// Replaces a session's join code, invalidating the old one. Returns the new code, or `None`
    /// when the session has no code. If the OS RNG fails the session is left without any code
    /// (nobody can join by code) rather than keeping the old one.
    pub(super) fn rotate_join_code(&mut self, id: SessionId) -> Option<String> {
        self.sessions.get(&id)?.code?;
        let fresh = self.random_code().ok();
        let session = self.sessions.get_mut(&id)?;
        session.code = fresh;
        session.code_text()
    }

    /// Resolves a join code without an early exit: every private session's code is compared in
    /// constant time, so response time does not reveal how much of a guess was right.
    pub(super) fn find_by_code(&self, code: &[u8; CODE_LEN]) -> Option<SessionId> {
        let mut found = None;
        for (&id, session) in &self.sessions {
            if let Some(stored) = &session.code
                && bool::from(stored.as_slice().ct_eq(code.as_slice()))
            {
                found = Some(id);
            }
        }
        found
    }
}

/// Uppercases and validates a client-supplied join code.
pub(super) fn normalize_code(text: &str) -> Option<[u8; CODE_LEN]> {
    let bytes = text.as_bytes();
    if bytes.len() != CODE_LEN {
        return None;
    }
    let mut code = [0u8; CODE_LEN];
    for (slot, &b) in code.iter_mut().zip(bytes) {
        let upper = b.to_ascii_uppercase();
        if !ALPHABET.contains(&upper) {
            return None;
        }
        *slot = upper;
    }
    Some(code)
}
