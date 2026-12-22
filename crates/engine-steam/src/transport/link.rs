//! Sending to peers, and admitting and removing them.

use std::time::Instant;

use engine_network::{Delivery, Error, Lane, LinkEvent, PeerId, Result};

use super::{Core, State, steam_error};
use crate::error::SteamError;
use crate::net::{NetConnId, NetSendFlags};
use crate::session::NetKey;
use crate::types::SteamId;
use crate::wire;

impl Core {
    // ---- sending ----

    pub(super) fn send(
        &mut self,
        peer: PeerId,
        lane: Lane,
        delivery: Delivery,
        payload: &[u8],
    ) -> Result<()> {
        if !lane.is_valid() {
            return Err(Error::Invalid("lane out of range"));
        }
        if self.admitted(peer).is_none() {
            return Err(Error::Invalid("unknown peer"));
        }
        if payload.len() > self.max_payload(delivery) {
            return Err(Error::Invalid("payload exceeds the Steam message limit"));
        }
        let Some(p) = self.peers.get_mut(&peer) else {
            return Err(Error::Invalid("unknown peer"));
        };
        let sequence = p.send_seq[usize::from(lane.0)];
        p.send_seq[usize::from(lane.0)] = sequence.wrapping_add(1);
        let frame = wire::encode_data(lane, delivery, sequence, payload);
        let flags = NetSendFlags {
            reliable: delivery.is_reliable(),
            no_nagle: !delivery.is_reliable(),
        };
        let conn = p.conn;
        match self
            .session
            .with_backend(|b| b.net_send(conn, &frame, flags))
        {
            Ok(()) => {
                p.stats.sent_bytes += frame.len() as u64;
                p.stats.sent_packets += 1;
                p.dirty |= flags.reliable;
                Ok(())
            }
            Err(SteamError::SendQueueFull) if flags.reliable => Err(Error::QueueFull),
            Err(SteamError::SendQueueFull) => {
                p.stats.dropped_unreliable += 1;
                Ok(())
            }
            Err(SteamError::MessageTooLarge) => {
                Err(Error::Invalid("payload exceeds the Steam message limit"))
            }
            Err(SteamError::ConnectionClosed) => Err(Error::Disconnected),
            Err(other) => Err(steam_error(other)),
        }
    }

    pub(super) fn send_control(&mut self, conn: NetConnId, frame: &[u8]) -> bool {
        let flags = NetSendFlags {
            reliable: true,
            no_nagle: true,
        };
        self.session
            .with_backend(|b| b.net_send(conn, frame, flags))
            .is_ok()
    }

    // ---- peers ----

    /// Removes a peer. `announce` emits `Disconnected`; the transport connection is closed
    /// unless it already ended.
    pub(super) fn remove_peer(&mut self, id: PeerId, reason: &str, announce: bool, linger: bool) {
        let Some(peer) = self.peers.remove(&id) else {
            return;
        };
        self.by_conn.remove(&peer.conn);
        let user = peer.auth_user;
        let conn = peer.conn;
        self.session.net_release(NetKey::Conn(conn));
        if let Some(user) = user {
            self.session.net_release(NetKey::Auth(user));
        }
        self.session.with_backend(|b| {
            let _ = b.net_close(conn, reason, linger);
            if let Some(user) = user {
                let _ = b.net_end_auth(user);
            }
        });
        if announce {
            self.out.push(LinkEvent::Disconnected {
                peer: id,
                reason: reason.to_owned(),
            });
        }
    }

    /// Drops a peer because it broke the protocol or failed authentication.
    pub(super) fn reject_peer(&mut self, id: PeerId, reason: &str) {
        let announce = self
            .peers
            .get(&id)
            .is_some_and(|p| p.state == State::Admitted || !self.is_server());
        self.remove_peer(id, reason, announce, false);
    }

    pub(super) fn admit(&mut self, id: PeerId, user: SteamId) {
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        peer.state = State::Admitted;
        peer.steam_id = Some(user);
        peer.deadline = Instant::now();
        let conn = peer.conn;
        if self.is_server() {
            let accept = wire::encode_accept(self.me);
            if !self.send_control(conn, &accept) {
                self.reject_peer(id, "could not send accept");
                return;
            }
        }
        self.out.push(LinkEvent::Authenticated(id));
        self.out.push(LinkEvent::Connected(id));
    }
}
