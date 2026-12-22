//! Authentication of a peer: Hello, Accept and the handshake deadline.

use std::time::Instant;

use engine_network::PeerId;

use super::{AuthPolicy, Core, MAX_PENDING_PER_USER, Role, State};
use crate::net::{NetEvent, NetRemote};
use crate::session::NetKey;
use crate::types::SteamId;

impl Core {
    pub(super) fn on_hello(&mut self, id: PeerId, user: SteamId, ticket: &[u8]) -> bool {
        let Role::Server { auth, .. } = &self.role else {
            return false;
        };
        let auth = *auth;
        let Some(remote) = self.peers.get(&id).map(|p| p.remote) else {
            return false;
        };
        if let NetRemote::Steam(authenticated) = remote
            && authenticated != user
        {
            self.reject_peer(
                id,
                "claimed SteamID differs from the authenticated identity",
            );
            return false;
        }
        if self.peers.iter().any(|(other, p)| {
            *other != id && p.state == State::Admitted && p.steam_id == Some(user)
        }) {
            self.reject_peer(id, "this SteamID is already connected");
            return false;
        }
        // Peers whose ticket for this SteamID is still being validated.
        let pending: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(other, p)| {
                **other != id && matches!(p.state, State::Authenticating(u) if u == user)
            })
            .map(|(other, _)| *other)
            .collect();
        if remote == NetRemote::Steam(user) {
            // Steam itself authenticated this connection as `user`, so it may replace an
            // older pending claim (the old one cannot be the real account's).
            for old in pending {
                self.reject_peer(old, "superseded by a newer login for this SteamID");
            }
            // Verdicts already queued for the superseded ticket must not admit this peer.
            self.gather_events();
            self.backlog
                .retain(|e| !matches!(e, NetEvent::AuthResult { user: u, .. } if *u == user));
        } else if pending.len() >= MAX_PENDING_PER_USER {
            // An unauthenticated peer can claim any SteamID; it must not be able to evict
            // a pending validation, so the newcomer is the one refused.
            self.reject_peer(id, "a login for this SteamID is already being validated");
            return false;
        }
        match auth {
            AuthPolicy::IdentityOnly => {
                if !matches!(remote, NetRemote::Steam(_)) {
                    self.reject_peer(id, "no authenticated identity");
                    return false;
                }
                self.admit(id, user);
            }
            AuthPolicy::Ticket => {
                match self
                    .session
                    .with_backend(|b| b.net_begin_auth(user, ticket))
                {
                    Ok(()) => {
                        self.session.net_claim(self.owner, NetKey::Auth(user));
                        if let Some(peer) = self.peers.get_mut(&id) {
                            peer.state = State::Authenticating(user);
                            peer.auth_user = Some(user);
                            peer.steam_id = Some(user);
                        }
                    }
                    Err(error) => {
                        self.reject_peer(id, &format!("invalid auth ticket: {error}"));
                        return false;
                    }
                }
            }
        }
        true
    }

    pub(super) fn on_accept(&mut self, id: PeerId, server: SteamId) -> bool {
        let want = match &self.role {
            Role::Client { expected, .. } => *expected,
            Role::Server { .. } => None,
        };
        let remote = self.peers.get(&id).map(|p| p.remote);
        let authenticated = match remote {
            Some(NetRemote::Steam(found)) => Some(found),
            _ => None,
        };
        if authenticated
            .or(want)
            .is_some_and(|expected| expected != server)
        {
            self.reject_peer(id, "server identity mismatch");
            return false;
        }
        self.admit(id, server);
        true
    }

    pub(super) fn expire(&mut self) {
        let now = Instant::now();
        let stale: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(_, p)| p.state != State::Admitted && now >= p.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in stale {
            self.reject_peer(id, "handshake timed out");
        }
    }
}
