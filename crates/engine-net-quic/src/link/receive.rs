//! Receive side of a [`Link`]: bounded stream and datagram parsing.
use super::{
    Budget, DATAGRAM_SEQUENCED, Fault, KIND_CONTROL, KIND_ORDERED, KIND_UNORDERED, Link, Phase,
    QUIC_PROTOCOL_VERSION, Received, append_bounded, close,
};
use crate::QuicLimits;
use engine_network::{Delivery, Lane};
use quinn_proto::{Dir, ReadError, StreamId};
use std::time::Instant;

pub(super) enum Inbound {
    Header {
        bytes: [u8; 2],
        have: usize,
    },
    Ordered(OrderedIn),
    Unordered {
        lane: Lane,
        body: Vec<u8>,
    },
    /// Control stream after its header: no further bytes are allowed before FIN.
    Control,
}
pub(super) struct OrderedIn {
    lane: Lane,
    length: [u8; 4],
    have: usize,
    body: Option<Vec<u8>>,
    expected: usize,
}

/// The connection state a stream header is checked against.
struct Gate<'a> {
    client: bool,
    /// The stream is the first server stream, where a client expects the welcome.
    control: bool,
    welcomed: &'a mut bool,
    ordered_lanes: &'a mut u16,
}
impl Gate<'_> {
    fn open(&mut self, [kind, arg]: [u8; 2]) -> std::result::Result<Inbound, Fault> {
        let lane = Lane(arg);
        Ok(match kind {
            KIND_CONTROL
                if self.client
                    && !*self.welcomed
                    && self.control
                    && arg == QUIC_PROTOCOL_VERSION =>
            {
                *self.welcomed = true;
                Inbound::Control
            }
            KIND_ORDERED
                if lane.is_valid()
                    && (!self.client || *self.welcomed)
                    && *self.ordered_lanes & (1 << arg) == 0 =>
            {
                *self.ordered_lanes |= 1 << arg;
                Inbound::Ordered(OrderedIn {
                    lane,
                    length: [0; 4],
                    have: 0,
                    body: None,
                    expected: 0,
                })
            }
            KIND_UNORDERED if lane.is_valid() && (!self.client || *self.welcomed) => {
                Inbound::Unordered {
                    lane,
                    body: Vec::new(),
                }
            }
            _ => return Err(Fault::protocol("invalid stream header")),
        })
    }
}

impl Inbound {
    /// Most bytes the next chunk may hold.
    fn want(&self, limits: &QuicLimits) -> usize {
        match self {
            Self::Header { have, .. } => 2 - *have,
            Self::Ordered(ordered) if ordered.body.is_none() => 4 - ordered.have,
            Self::Ordered(ordered) => ordered.expected - ordered.body.as_ref().map_or(0, Vec::len),
            Self::Unordered { body, .. } => limits.max_message_bytes + 1 - body.len(),
            Self::Control => 1,
        }
    }
    /// Engine peers never reset streams. A reset message stream would deliver a truncated
    /// reliable message, so it is a protocol fault; a reset before the header completes fails
    /// in [`finish`] as a stream that ended before its header.
    fn reset(&self) -> std::result::Result<(), Fault> {
        match self {
            Self::Ordered(_) | Self::Control => {
                Err(Fault::protocol("peer reset a reliable-ordered stream"))
            }
            Self::Unordered { .. } => {
                Err(Fault::protocol("peer reset a reliable-unordered stream"))
            }
            Self::Header { .. } => Ok(()),
        }
    }
    /// Consumes a chunk of at most [`Inbound::want`] bytes.
    fn absorb(
        &mut self,
        chunk: &[u8],
        gate: &mut Gate<'_>,
        budget: &mut Budget,
        limits: &QuicLimits,
        received: &mut Vec<Received>,
    ) -> std::result::Result<(), Fault> {
        match self {
            Self::Header { bytes, have } => {
                bytes[*have..*have + chunk.len()].copy_from_slice(chunk);
                *have += chunk.len();
                if *have == 2 {
                    let header = *bytes;
                    *self = gate.open(header)?;
                }
                Ok(())
            }
            Self::Ordered(ordered) => ordered.absorb(chunk, budget, limits, received),
            Self::Unordered { body, .. } => {
                append_bounded(body, chunk, limits.max_message_bytes + 1);
                if body.len() > limits.max_message_bytes {
                    return Err(Fault::protocol("message exceeds max_message_bytes"));
                }
                Ok(())
            }
            Self::Control => Err(Fault::protocol("unexpected control stream data")),
        }
    }
}

impl OrderedIn {
    /// Reads the length prefix, then the body, emitting each completed message.
    fn absorb(
        &mut self,
        chunk: &[u8],
        budget: &mut Budget,
        limits: &QuicLimits,
        received: &mut Vec<Received>,
    ) -> std::result::Result<(), Fault> {
        if let Some(body) = &mut self.body {
            append_bounded(body, chunk, self.expected);
        } else {
            self.length[self.have..self.have + chunk.len()].copy_from_slice(chunk);
            self.have += chunk.len();
            if self.have < 4 {
                return Ok(());
            }
            self.expected = u32::from_be_bytes(self.length) as usize;
            if self.expected > limits.max_message_bytes {
                return Err(Fault::protocol("message exceeds max_message_bytes"));
            }
            self.body = Some(Vec::with_capacity(self.expected.min(64 * 1024)));
        }
        if self.body.as_ref().is_some_and(|b| b.len() == self.expected) {
            received.push(Received {
                lane: self.lane,
                delivery: Delivery::ReliableOrdered,
                payload: self.body.take().unwrap_or_default(),
            });
            self.have = 0;
            budget.messages -= 1;
        }
        Ok(())
    }
}

/// Handles the end of a stream: emits an unordered message or rejects a truncated stream.
fn finish(
    state: Option<Inbound>,
    budget: &mut Budget,
    received: &mut Vec<Received>,
) -> std::result::Result<(), Fault> {
    match state {
        Some(Inbound::Unordered { lane, body }) => {
            budget.messages = budget.messages.saturating_sub(1);
            received.push(Received {
                lane,
                delivery: Delivery::ReliableUnordered,
                payload: body,
            });
        }
        Some(Inbound::Ordered(ordered)) if ordered.have != 0 || ordered.body.is_some() => {
            return Err(Fault::protocol("truncated reliable-ordered stream"));
        }
        Some(Inbound::Header { .. }) => {
            return Err(Fault::protocol("stream ended before its header"));
        }
        _ => {}
    }
    Ok(())
}

impl Link {
    /// Client: reads only the first server stream until the welcome arrives.
    pub(crate) fn receive_welcome(
        &mut self,
        limits: &QuicLimits,
    ) -> std::result::Result<bool, Fault> {
        let mut budget = Budget {
            messages: 1,
            bytes: 2,
        };
        self.receive_streams(&mut budget, true, limits, &mut Vec::new())?;
        if self.welcomed {
            self.phase = Phase::Admitted;
        }
        Ok(self.welcomed)
    }

    /// Reads admitted-peer streams and datagrams within `budget`.
    pub(crate) fn receive(
        &mut self,
        budget: &mut Budget,
        client: bool,
        limits: &QuicLimits,
        now: Instant,
    ) -> std::result::Result<Vec<Received>, Fault> {
        if now.duration_since(self.rate_started).as_secs() >= 1 {
            self.rate_started = now;
            self.rate_bytes = 0;
            self.rate_messages = 0;
        }
        let mut received = Vec::new();
        self.receive_streams(budget, client, limits, &mut received)?;
        self.receive_datagrams(budget, &mut received)?;
        for message in &received {
            self.rate_messages += 1;
            self.rate_bytes = self.rate_bytes.saturating_add(message.payload.len());
        }
        if self.rate_messages > limits.max_messages_per_second
            || self.rate_bytes > limits.max_received_bytes_per_second
        {
            return Err(Fault {
                code: close::RATE,
                reason: "receive rate exceeded",
            });
        }
        Ok(received)
    }

    fn receive_streams(
        &mut self,
        budget: &mut Budget,
        client: bool,
        limits: &QuicLimits,
        received: &mut Vec<Received>,
    ) -> std::result::Result<(), Fault> {
        while let Some(stream) = self.conn.streams().accept(Dir::Uni) {
            if client && self.control_stream.is_none() {
                self.control_stream = Some(stream);
            }
            self.inbound.insert(
                stream,
                Inbound::Header {
                    bytes: [0; 2],
                    have: 0,
                },
            );
        }
        let streams: Vec<StreamId> = self.inbound.keys().copied().collect();
        for stream in streams {
            if budget.messages == 0 || budget.bytes == 0 {
                break;
            }
            // Before the welcome a client reads nothing but the control stream.
            if client && !self.welcomed && Some(stream) != self.control_stream {
                continue;
            }
            self.read_stream(stream, budget, client, limits, received)?;
        }
        Ok(())
    }

    fn read_stream(
        &mut self,
        stream: StreamId,
        budget: &mut Budget,
        client: bool,
        limits: &QuicLimits,
        received: &mut Vec<Received>,
    ) -> std::result::Result<(), Fault> {
        let Self {
            conn,
            inbound,
            ordered_lanes,
            welcomed,
            control_stream,
            ..
        } = self;
        let mut recv = conn.recv_stream(stream);
        let Ok(mut chunks) = recv.read(true) else {
            inbound.remove(&stream);
            return Ok(());
        };
        let Some(state) = inbound.get_mut(&stream) else {
            return Ok(());
        };
        let mut gate = Gate {
            client,
            control: Some(stream) == *control_stream,
            welcomed,
            ordered_lanes,
        };
        let mut finished = false;
        let mut outcome = Ok(());
        while budget.messages > 0 && budget.bytes > 0 {
            let want = state.want(limits);
            let chunk = match chunks.next(want.min(budget.bytes)) {
                Ok(Some(chunk)) => chunk.bytes,
                Ok(None) => {
                    finished = true;
                    break;
                }
                Err(ReadError::Blocked) => break,
                Err(ReadError::Reset(_)) => {
                    outcome = state.reset();
                    finished = true;
                    break;
                }
            };
            budget.bytes = budget.bytes.saturating_sub(chunk.len());
            outcome = state.absorb(&chunk, &mut gate, budget, limits, received);
            if outcome.is_err() {
                break;
            }
        }
        let _ = chunks.finalize();
        outcome?;
        if finished {
            finish(inbound.remove(&stream), budget, received)?;
        }
        Ok(())
    }

    fn receive_datagrams(
        &mut self,
        budget: &mut Budget,
        received: &mut Vec<Received>,
    ) -> std::result::Result<(), Fault> {
        while budget.messages > 0 && budget.bytes > 0 {
            let Some(datagram) = self.conn.datagrams().recv() else {
                break;
            };
            budget.bytes = budget.bytes.saturating_sub(datagram.len());
            let (delivery, lane, payload) = match datagram.as_ref() {
                [byte, payload @ ..] if *byte <= Lane::MAX => {
                    (Delivery::Unreliable, Lane(*byte), payload)
                }
                [byte, high, low, payload @ ..] if byte & 0xF0 == DATAGRAM_SEQUENCED => {
                    let lane = Lane(byte & 0x0F);
                    let sequence = u16::from_be_bytes([*high, *low]);
                    let last = &mut self.receive_sequence[usize::from(lane.0)];
                    // Serial-number arithmetic (RFC 1982) tolerates u16 wrap-around.
                    if last.is_some_and(|last| (sequence.wrapping_sub(last) as i16) <= 0) {
                        self.dropped_unreliable += 1;
                        continue;
                    }
                    *last = Some(sequence);
                    (Delivery::UnreliableSequenced, lane, payload)
                }
                _ => return Err(Fault::protocol("malformed datagram header")),
            };
            budget.messages -= 1;
            received.push(Received {
                lane,
                delivery,
                payload: payload.to_vec(),
            });
        }
        Ok(())
    }
}
