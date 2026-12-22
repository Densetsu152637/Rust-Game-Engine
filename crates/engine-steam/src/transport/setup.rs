//! Dialing, the networking event queue and the steps before a peer sends its first frame.

use std::collections::VecDeque;
use std::time::Instant;

use engine_network::{LinkEvent, SERVER_PEER};

use super::{AuthPolicy, Core, Dial, Peer, Role, State, Target};
use crate::net::{NetConnId, NetEvent, NetRemote, RelayStatus};
use crate::session::NetKey;
use crate::types::SteamId;
use crate::wire;

impl Core {
    // ---- connection setup ----

    pub(super) fn advance_dial(&mut self) {
        let Role::Client { dial, .. } = &self.role else {
            return;
        };
        let Some(Dial { target, started }) = dial.as_ref().copied() else {
            return;
        };
        let fail = |core: &mut Self, reason: &str| {
            if let Role::Client { dial, .. } = &mut core.role {
                *dial = None;
            }
            core.out.push(LinkEvent::Disconnected {
                peer: SERVER_PEER,
                reason: reason.to_owned(),
            });
        };
        let result = match target {
            Target::Ip(addr) => self.session.with_backend(|b| b.net_connect_ip(addr)),
            Target::P2p { host, virtual_port } => {
                match self.relay_status() {
                    RelayStatus::Ready => {}
                    RelayStatus::Failed(why) => {
                        fail(self, &format!("relay network failed: {why}"));
                        return;
                    }
                    RelayStatus::NotStarted | RelayStatus::Pending => {
                        if started.elapsed() >= self.limits.relay_timeout {
                            fail(self, "relay network is not ready");
                        }
                        return;
                    }
                }
                self.session
                    .with_backend(|b| b.net_connect_p2p(host, virtual_port))
            }
        };
        match result {
            Ok(conn) => {
                if let Role::Client { dial, .. } = &mut self.role {
                    *dial = None;
                }
                let deadline = Instant::now() + self.limits.handshake_timeout;
                self.session.net_claim(self.owner, NetKey::Conn(conn));
                self.peers.insert(
                    SERVER_PEER,
                    Peer::new(conn, State::Dialing, NetRemote::Unknown, deadline),
                );
                self.by_conn.insert(conn, SERVER_PEER);
            }
            Err(error) => fail(self, &format!("connect failed: {error}")),
        }
    }

    /// Moves backend events into the backlog, rejecting connection requests beyond the cap.
    pub(super) fn gather_events(&mut self) {
        let events = self.session.net_events(self.owner);
        let mut pending = self
            .backlog
            .iter()
            .filter(|e| matches!(e, NetEvent::ConnectionRequest { .. }))
            .count();
        for event in events {
            if let NetEvent::ConnectionRequest { conn, .. } = &event {
                if pending >= self.limits.max_pending_requests {
                    let conn = *conn;
                    self.refuse(conn, "too many pending connections");
                    continue;
                }
                pending += 1;
            }
            self.backlog.push_back(event);
        }
    }

    pub(super) fn process_events(&mut self, mut accepts: usize) {
        // Requests beyond the accept budget wait (in order); everything else proceeds.
        let mut deferred = VecDeque::new();
        while let Some(event) = self.backlog.pop_front() {
            if matches!(event, NetEvent::ConnectionRequest { .. }) && accepts == 0 {
                deferred.push_back(event);
                continue;
            }
            match event {
                NetEvent::ConnectionRequest { conn, remote, .. } => {
                    accepts -= 1;
                    self.on_request(conn, remote);
                }
                NetEvent::Connected { conn, remote } => self.on_connected(conn, remote),
                NetEvent::Closed { conn, reason } => {
                    if let Some(peer) = self
                        .by_conn
                        .get(&conn)
                        .and_then(|id| self.peers.get_mut(id))
                    {
                        peer.closed = Some(reason);
                    }
                }
                NetEvent::AuthResult {
                    user,
                    accepted,
                    reason,
                } => self.on_auth_result(user, accepted, &reason),
            }
        }
        self.backlog = deferred;
    }

    /// Rejects a connection request and drops its router ownership.
    fn refuse(&mut self, conn: NetConnId, reason: &str) {
        self.session.net_release(NetKey::Conn(conn));
        self.session.with_backend(|b| {
            let _ = b.net_close(conn, reason, false);
        });
    }

    fn on_request(&mut self, conn: NetConnId, remote: NetRemote) {
        let Role::Server { auth, .. } = &self.role else {
            return;
        };
        let identity_ok = *auth == AuthPolicy::Ticket || matches!(remote, NetRemote::Steam(_));
        if self.peers.len() >= self.limits.max_peers || !identity_ok {
            let reason = if identity_ok {
                "server is full"
            } else {
                "no authenticated identity"
            };
            self.refuse(conn, reason);
            return;
        }
        if self.session.with_backend(|b| b.net_accept(conn)).is_err() {
            self.session.net_release(NetKey::Conn(conn));
            return;
        }
        let id = self.next_peer;
        self.next_peer += 1;
        let deadline = Instant::now() + self.limits.handshake_timeout;
        self.peers
            .insert(id, Peer::new(conn, State::Accepting, remote, deadline));
        self.by_conn.insert(conn, id);
    }

    pub(super) fn on_connected(&mut self, conn: NetConnId, remote: NetRemote) {
        let Some(&id) = self.by_conn.get(&conn) else {
            return;
        };
        let expected = match &self.role {
            Role::Client { expected, .. } => *expected,
            Role::Server { .. } => None,
        };
        let is_server = self.is_server();
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        peer.remote = remote;
        let state = peer.state;
        match (state, is_server) {
            (State::Accepting, true) => peer.state = State::AwaitHello,
            (State::Dialing, false) => {
                // A P2P connection reports the authenticated identity of the server.
                if let (NetRemote::Steam(found), Some(want)) = (remote, expected)
                    && found != want
                {
                    self.reject_peer(id, "server identity mismatch");
                    return;
                }
                peer.state = State::NeedTicket;
            }
            _ => {}
        }
    }

    pub(super) fn on_auth_result(&mut self, user: SteamId, accepted: bool, reason: &str) {
        let Some((&id, peer)) = self.peers.iter().find(|(_, p)| p.auth_user == Some(user)) else {
            return;
        };
        match (peer.state, accepted) {
            (State::Authenticating(_), true) => self.admit(id, user),
            (State::Authenticating(_), false) => {
                self.reject_peer(id, &format!("authentication failed: {reason}"));
            }
            (State::Admitted, false) => {
                self.reject_peer(id, &format!("authentication revoked: {reason}"));
            }
            _ => {}
        }
    }

    pub(super) fn advance_client_handshake(&mut self) {
        let Some(peer) = self.peers.get(&SERVER_PEER) else {
            return;
        };
        if peer.state != State::NeedTicket {
            return;
        }
        let conn = peer.conn;
        let Ok(ticket) = self.session.with_backend(|b| b.auth_session_ticket()) else {
            return; // Steam issues tickets asynchronously; retry next poll until the deadline.
        };
        if ticket.data.len() > wire::MAX_TICKET {
            let handle = ticket.handle;
            self.session.with_backend(|b| {
                let _ = b.cancel_auth_ticket(handle);
            });
            self.reject_peer(SERVER_PEER, "auth ticket too large");
            return;
        }
        let hello = wire::encode_hello(self.me, &ticket.data);
        if let Role::Client { ticket: slot, .. } = &mut self.role {
            *slot = Some(ticket);
        }
        if !self.send_control(conn, &hello) {
            self.reject_peer(SERVER_PEER, "could not send hello");
            return;
        }
        if let Some(peer) = self.peers.get_mut(&SERVER_PEER) {
            peer.state = State::AwaitAccept;
        }
    }
}
