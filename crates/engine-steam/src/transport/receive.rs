//! Receiving frames, and the per-tick poll, statistics and disconnect.

use std::collections::VecDeque;

use engine_network::{
    Delivery, Lane, LinkEvent, LinkStats, PeerId, PollBudget, Result, SERVER_PEER,
};

use super::{Budget, Core, RECEIVE_BATCH, Role, State};
use crate::net::NetConnId;
use crate::wire::{self, Frame};

impl Core {
    // ---- receiving ----

    pub(super) fn receive(&mut self, budget: &mut Budget) {
        let ids: Vec<PeerId> = self.peers.keys().copied().collect();
        if ids.is_empty() {
            return;
        }
        let start = self.rotate % ids.len();
        self.rotate = self.rotate.wrapping_add(1);
        for offset in 0..ids.len() {
            let id = ids[(start + offset) % ids.len()];
            self.receive_from(id, budget);
        }
    }

    fn receive_from(&mut self, id: PeerId, budget: &mut Budget) {
        loop {
            if budget.messages == 0 {
                return;
            }
            let Some(peer) = self.peers.get_mut(&id) else {
                return;
            };
            let conn = peer.conn;
            let connected = !matches!(
                peer.state,
                State::Accepting | State::Dialing | State::NeedTicket
            );
            let mut frames: VecDeque<Vec<u8>> = std::mem::take(&mut peer.stash);
            if connected && frames.is_empty() {
                let want = budget.messages.min(RECEIVE_BATCH);
                if let Ok(batch) = self.session.with_backend(|b| b.net_receive(conn, want)) {
                    frames.extend(batch);
                }
            }
            if frames.is_empty() {
                if let Some(reason) = self.peers.get(&id).and_then(|p| p.closed.clone()) {
                    let announce = self
                        .peers
                        .get(&id)
                        .is_some_and(|p| p.state == State::Admitted || !self.is_server());
                    self.remove_peer(id, &reason, announce, false);
                }
                return;
            }
            while let Some(frame) = frames.pop_front() {
                if !budget.fits(frame.len()) {
                    frames.push_front(frame);
                    if let Some(peer) = self.peers.get_mut(&id) {
                        peer.stash = frames;
                    }
                    return;
                }
                budget.take(frame.len());
                if !self.on_frame(id, &frame) {
                    return;
                }
            }
        }
    }

    /// Processes one received frame; false when the peer was removed.
    fn on_frame(&mut self, id: PeerId, frame: &[u8]) -> bool {
        let decoded = match wire::decode(frame) {
            Ok(frame) => frame,
            Err(reason) => {
                self.reject_peer(id, &format!("protocol violation: {reason}"));
                return false;
            }
        };
        let Some(state) = self.peers.get(&id).map(|p| p.state) else {
            return false;
        };
        match (state, decoded) {
            (
                State::Admitted,
                Frame::Data {
                    lane,
                    delivery,
                    sequence,
                    payload,
                },
            ) => {
                self.on_data(id, lane, delivery, sequence, payload);
                true
            }
            (State::AwaitHello, Frame::Hello { user, ticket }) if self.is_server() => {
                self.on_hello(id, user, ticket)
            }
            (State::AwaitAccept, Frame::Accept { server }) if !self.is_server() => {
                self.on_accept(id, server)
            }
            _ => {
                self.reject_peer(id, "protocol violation: unexpected frame");
                false
            }
        }
    }

    fn on_data(
        &mut self,
        id: PeerId,
        lane: Lane,
        delivery: Delivery,
        sequence: Option<u32>,
        payload: &[u8],
    ) {
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        if let Some(sequence) = sequence {
            let newest = &mut peer.recv_newest[usize::from(lane.0)];
            if newest.is_some_and(|n| !wire::newer(sequence, n)) {
                peer.stats.dropped_unreliable += 1;
                return;
            }
            *newest = Some(sequence);
        }
        peer.stats.received_bytes += payload.len() as u64;
        peer.stats.received_packets += 1;
        self.out.push(LinkEvent::Message {
            peer: id,
            lane,
            delivery,
            payload: payload.to_vec(),
        });
    }

    fn flush(&mut self) {
        let dirty: Vec<NetConnId> = self
            .peers
            .values_mut()
            .filter_map(|p| std::mem::take(&mut p.dirty).then_some(p.conn))
            .collect();
        if dirty.is_empty() {
            return;
        }
        self.session.with_backend(|b| {
            for conn in dirty {
                let _ = b.net_flush(conn);
            }
        });
    }

    pub(super) fn poll(&mut self, budget: PollBudget) -> Result<Vec<LinkEvent>> {
        if budget.max_messages == 0 && budget.max_bytes == 0 && budget.max_accepts == 0 {
            return Ok(Vec::new());
        }
        self.advance_dial();
        self.gather_events();
        self.process_events(budget.max_accepts);
        self.advance_client_handshake();
        let mut work = Budget {
            messages: budget.max_messages,
            bytes: budget.max_bytes,
            consumed: false,
        };
        self.receive(&mut work);
        // Events raised while receiving (auth verdicts from instant backends).
        self.expire();
        self.flush();
        Ok(std::mem::take(&mut self.out))
    }

    pub(super) fn stats(&self, peer: PeerId) -> Option<LinkStats> {
        let p = self.admitted(peer)?;
        let mut stats = p.stats;
        if let Some(net) = self.session.with_backend(|b| b.net_conn_stats(p.conn)) {
            stats.rtt_ms = net.ping_ms;
            stats.queued_bytes = net.queued_bytes;
        }
        Some(stats)
    }

    pub(super) fn disconnect(&mut self, peer: PeerId) -> bool {
        if self.peers.contains_key(&peer) {
            self.remove_peer(peer, "disconnected locally", false, true);
            return true;
        }
        if peer == SERVER_PEER
            && let Role::Client { dial, .. } = &mut self.role
            && dial.take().is_some()
        {
            return true;
        }
        false
    }
}
