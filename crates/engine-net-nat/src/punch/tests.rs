use super::*;
use crate::Candidate;

fn addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}
fn set(ports: &[u16]) -> CandidateSet {
    let mut set = CandidateSet::new();
    for &port in ports {
        set.push(Candidate {
            kind: CandidateKind::ServerReflexive,
            addr: addr(port),
        })
        .unwrap();
    }
    set
}
/// Delivers every due datagram between two in-memory sessions at `a_addr`/`b_addr`.
fn exchange(
    a: &mut PunchSession,
    a_addr: SocketAddr,
    b: &mut PunchSession,
    b_addr: SocketAddr,
    now: Instant,
) {
    while let Some(t) = a.poll_transmit(now) {
        if t.destination == b_addr {
            assert!(b.handle(now, a_addr, &t.payload));
        }
    }
    while let Some(t) = b.poll_transmit(now) {
        if t.destination == a_addr {
            assert!(a.handle(now, b_addr, &t.payload));
        }
    }
}

#[test]
fn sessions_select_the_working_pair_on_both_sides() {
    let t0 = Instant::now();
    let secret = PunchSecret::generate().unwrap();
    let (a_addr, b_addr) = (addr(1000), addr(2000));
    let config = PunchConfig::default();
    let mut a = PunchSession::new(
        t0,
        PunchRole::Controlling,
        &secret,
        &set(&[2000, 2999]),
        config.clone(),
    )
    .unwrap();
    let mut b =
        PunchSession::new(t0, PunchRole::Controlled, &secret, &set(&[1000]), config).unwrap();
    for step in 0..50 {
        exchange(
            &mut a,
            a_addr,
            &mut b,
            b_addr,
            t0 + Duration::from_millis(10 * step),
        );
    }
    let PunchOutcome::Connected(path) = a.outcome() else {
        panic!("controlling not connected: {:?}", a.outcome())
    };
    assert_eq!(path.remote, b_addr);
    assert!(matches!(b.outcome(), PunchOutcome::Connected(p) if p.remote == a_addr));
    assert_eq!(a.observed_by_peer(), Some(a_addr));
    assert_eq!(a.stats().rejected_auth + b.stats().rejected_auth, 0);
}

#[test]
fn forged_reflected_and_replayed_datagrams_are_ignored() {
    let t0 = Instant::now();
    let secret = PunchSecret::generate().unwrap();
    let config = PunchConfig::default();
    let mut a = PunchSession::new(
        t0,
        PunchRole::Controlling,
        &secret,
        &set(&[2000]),
        config.clone(),
    )
    .unwrap();
    let mut b = PunchSession::new(
        t0,
        PunchRole::Controlled,
        &secret,
        &set(&[1000]),
        config.clone(),
    )
    .unwrap();
    let probe = a.poll_transmit(t0).unwrap();

    // Same session ID, different key: authentication fails, nothing is answered.
    let attacker_secret = PunchSecret::generate().unwrap();
    let mut forger = PunchSession::new(
        t0,
        PunchRole::Controlling,
        &attacker_secret,
        &set(&[2000]),
        config,
    )
    .unwrap();
    forger.session = b.session;
    let forged = forger.poll_transmit(t0).unwrap();
    assert!(b.handle(t0, addr(6666), &forged.payload));
    let mut tampered = probe.payload.clone();
    tampered[20] ^= 1;
    assert!(b.handle(t0, addr(1000), &tampered));
    assert_eq!(b.stats().rejected_auth, 2);
    assert!(
        b.poll_transmit(t0)
            .is_some_and(|t| t.destination == addr(1000)),
        "own probe only"
    );
    assert!(b.pending_acks.is_empty());

    // A's own probe reflected back at A is refused by the role check.
    assert!(a.handle(t0, addr(2000), &probe.payload));
    assert_eq!(a.stats().rejected_role, 1);

    // A genuine ack is accepted once; its replay matches no outstanding transaction.
    assert!(b.handle(t0, addr(1000), &probe.payload));
    // A replayed probe (even from a spoofed source) is not answered again.
    assert!(b.handle(t0, addr(6667), &probe.payload));
    assert_eq!(b.stats().rejected_replay, 1);
    assert_eq!(b.pending_acks.len(), 1);
    let ack = b.poll_transmit(t0).unwrap();
    assert!(a.handle(t0, addr(2000), &ack.payload));
    assert!(a.handle(t0, addr(2000), &ack.payload));
    assert_eq!(a.stats().acks_received, 1);
    assert_eq!(a.stats().rejected_unmatched, 1);
    // An ack from a different address than the probed one is not matched either.
    let mut c = PunchSession::new(
        t0,
        PunchRole::Controlled,
        &secret,
        &set(&[1000]),
        PunchConfig::default(),
    )
    .unwrap();
    let probe = a.poll_transmit(t0 + Duration::from_millis(50));
    if let Some(probe) = probe {
        assert!(c.handle(t0, addr(1000), &probe.payload));
        let ack = c.poll_transmit(t0).unwrap();
        assert!(a.handle(t0, addr(7777), &ack.payload));
        assert_eq!(a.stats().rejected_unmatched, 2);
    }
    // Foreign sessions are not consumed at all.
    let other = PunchSecret::generate().unwrap();
    let mut d = PunchSession::new(
        t0,
        PunchRole::Controlled,
        &other,
        &set(&[1000]),
        PunchConfig::default(),
    )
    .unwrap();
    assert!(!d.handle(t0, addr(1000), &ack.payload));
}

#[test]
fn acknowledgement_rate_and_size_are_bounded() {
    let t0 = Instant::now();
    let secret = PunchSecret::generate().unwrap();
    let config = PunchConfig {
        max_acks_per_second: 8,
        ..PunchConfig::default()
    };
    let a = PunchSession::new(
        t0,
        PunchRole::Controlling,
        &secret,
        &set(&[2000]),
        PunchConfig::default(),
    )
    .unwrap();
    let mut b = PunchSession::new(
        t0,
        PunchRole::Controlled,
        &secret,
        &CandidateSet::new(),
        config,
    )
    .unwrap();
    // 100 distinct authentic probes (fresh transaction IDs) in one instant.
    for i in 0..100_u8 {
        let probe = a.encode(kind::PUNCH_PROBE, FLAG_CONTROLLING, &[i; TXID_LEN], None);
        assert!(b.handle(t0, addr(1000), &probe));
    }
    let mut acks = 0;
    while let Some(t) = b.poll_transmit(t0) {
        assert_eq!(t.payload.len(), PUNCH_LEN, "no amplification");
        acks += usize::from(decode_punch(&t.payload).unwrap().kind == kind::PUNCH_ACK);
    }
    assert_eq!(acks, 4, "burst bounded");
    assert_eq!(b.stats().rate_limited, 96);
}

#[test]
fn unreachable_peers_time_out_after_bounded_probes() {
    let t0 = Instant::now();
    let secret = PunchSecret::generate().unwrap();
    let config = PunchConfig {
        max_probes_per_candidate: 10,
        timeout: Duration::from_secs(1),
        ..PunchConfig::default()
    };
    let mut a = PunchSession::new(
        t0,
        PunchRole::Controlling,
        &secret,
        &set(&[2000, 2001]),
        config,
    )
    .unwrap();
    let mut sent = 0;
    for step in 0..200 {
        while a
            .poll_transmit(t0 + Duration::from_millis(10 * step))
            .is_some()
        {
            sent += 1;
        }
    }
    assert_eq!(sent, 20);
    assert_eq!(a.outcome(), PunchOutcome::TimedOut);
}
