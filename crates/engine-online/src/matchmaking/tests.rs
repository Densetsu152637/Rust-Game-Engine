use super::*;

fn spec(mode: &str, region: &str, rating: i32, party: u8) -> TicketSpec {
    TicketSpec {
        mode: mode.into(),
        region: region.into(),
        rating,
        party_size: party,
        attributes: Attributes::new(),
        latencies: BTreeMap::new(),
        candidates: None,
    }
}
fn mm(rules: Vec<ModeRules>) -> Matchmaker {
    Matchmaker::new(OnlineLimits::default(), rules).unwrap()
}
fn duel() -> ModeRules {
    ModeRules::default()
}

#[test]
fn window_widens_with_wait_and_is_capped() {
    let r = duel();
    assert_eq!(r.window(0), 50);
    assert_eq!(r.window(999), 50);
    assert_eq!(r.window(1000), 75);
    assert_eq!(r.window(10_000), 300);
    assert_eq!(r.window(10_000_000), 1000);
    assert_eq!(r.window(u64::MAX), 1000);
}

#[test]
fn close_ratings_match_immediately_distant_ones_wait_then_match() {
    let mut m = mm(vec![duel()]);
    m.enqueue(1, "a", &spec("duel", "eu", 1500, 1), None, 0)
        .unwrap();
    m.enqueue(2, "b", &spec("duel", "eu", 1540, 1), None, 0)
        .unwrap();
    m.enqueue(3, "c", &spec("duel", "eu", 1900, 1), None, 0)
        .unwrap();
    let out = m.tick(0);
    assert_eq!(out.matches.len(), 1);
    let mut ids: Vec<PeerId> = out.matches[0].tickets().map(|t| t.peer).collect();
    ids.sort();
    assert_eq!(ids, vec![1, 2]);
    assert_eq!(out.matches[0].rating_spread, 40);
    assert_eq!(out.matches[0].region, "eu");
    // The outlier waits; peer 4 arrives within the outlier's widened window.
    m.enqueue(4, "d", &spec("duel", "eu", 1650, 1), None, 5_000)
        .unwrap();
    assert!(
        m.tick(5_000).matches.is_empty(),
        "|1900-1650| > window(5s)=175"
    );
    let out = m.tick(10_000);
    assert_eq!(out.matches.len(), 1, "window(10s)=300 now covers 250");
    assert_eq!(out.matches[0].rating_spread, 250);
    assert!(m.is_empty());
}

#[test]
fn tickets_expire_cancel_and_queues_are_bounded() {
    let limits = OnlineLimits {
        max_tickets: 3,
        max_tickets_per_mode: 2,
        ..OnlineLimits::default()
    };
    let mut m = Matchmaker::new(
        limits,
        vec![
            ModeRules {
                max_wait_ms: 3000,
                ..duel()
            },
            ModeRules {
                name: "ffa".into(),
                ..duel()
            },
        ],
    )
    .unwrap();
    assert_eq!(
        m.enqueue(1, "a", &spec("nope", "eu", 1, 1), None, 0),
        Err(MatchError::UnknownMode)
    );
    assert_eq!(
        m.enqueue(1, "a", &spec("duel", "eu", 1, 2), None, 0),
        Err(MatchError::Invalid("party larger than a team"))
    );
    let a = m
        .enqueue(1, "a", &spec("duel", "eu", 0, 1), None, 0)
        .unwrap();
    assert_eq!(
        m.enqueue(1, "a", &spec("duel", "eu", 0, 1), None, 0),
        Err(MatchError::AlreadyQueued)
    );
    m.enqueue(2, "b", &spec("duel", "us", 9999, 1), None, 0)
        .unwrap();
    assert_eq!(
        m.enqueue(3, "c", &spec("duel", "eu", 0, 1), None, 0),
        Err(MatchError::QueueFull),
        "per-mode bound"
    );
    m.enqueue(4, "d", &spec("ffa", "eu", 0, 1), None, 0)
        .unwrap();
    assert_eq!(
        m.enqueue(5, "e", &spec("ffa", "eu", 0, 1), None, 0),
        Err(MatchError::QueueFull),
        "global bound"
    );
    assert!(!m.cancel(2, a), "only the owner can cancel");
    assert!(m.cancel(1, a));
    assert!(!m.cancel(1, a));
    let out = m.tick(3000);
    assert_eq!(
        out.expired.iter().map(|t| t.peer).collect::<Vec<_>>(),
        vec![2]
    );
    assert!(m.peer_gone(4).is_some());
    assert!(m.is_empty());
}

#[test]
fn region_rule_uses_shared_regions_and_latency_sets() {
    let mut m = mm(vec![duel()]);
    let mut near = spec("duel", "eu", 1500, 1);
    near.latencies.insert("us".into(), 150);
    m.enqueue(1, "a", &near, None, 0).unwrap();
    m.enqueue(2, "b", &spec("duel", "us", 1500, 1), None, 0)
        .unwrap();
    assert!(m.tick(0).matches.is_empty(), "us at 150ms exceeds 120ms");
    let mut ok = spec("duel", "eu", 1500, 1);
    ok.latencies.insert("us".into(), 90);
    m.enqueue(3, "c", &ok, None, 0).unwrap();
    let out = m.tick(0);
    assert_eq!(out.matches.len(), 1);
    // Peer 3 (eu + us@90) pairs with the oldest compatible ticket; result region is shared.
    let region = &out.matches[0].region;
    assert!(["eu", "us"].contains(&region.as_str()));
    let peers: BTreeSet<PeerId> = out.matches[0].tickets().map(|t| t.peer).collect();
    assert!(peers.contains(&3));
}

#[test]
fn must_match_attributes_partition_the_pool() {
    let mut m = mm(vec![ModeRules {
        must_match: vec!["map".into()],
        ..duel()
    }]);
    let with = |map: &str| {
        let mut s = spec("duel", "eu", 1500, 1);
        s.attributes.insert("map".into(), map.into());
        s
    };
    m.enqueue(1, "a", &with("dust"), None, 0).unwrap();
    m.enqueue(2, "b", &with("ice"), None, 0).unwrap();
    assert!(m.tick(0).matches.is_empty());
    m.enqueue(3, "c", &with("ice"), None, 0).unwrap();
    let out = m.tick(0);
    let mut peers: Vec<PeerId> = out.matches[0].tickets().map(|t| t.peer).collect();
    peers.sort();
    assert_eq!(peers, vec![2, 3]);
}

#[test]
fn parties_that_fit_form_exactly_full_teams() {
    let rules = ModeRules {
        name: "squad".into(),
        team_count: 2,
        team_size: 3,
        base_window: 1000,
        ..duel()
    };
    let mut m = mm(vec![rules]);
    for (peer, party, rating) in [(1, 2, 1500), (2, 2, 1490), (3, 1, 1520), (4, 1, 1480)] {
        m.enqueue(peer, "p", &spec("squad", "eu", rating, party), None, 0)
            .unwrap();
    }
    let out = m.tick(0);
    assert_eq!(out.matches.len(), 1);
    for team in &out.matches[0].teams {
        assert_eq!(
            team.iter()
                .map(|t| usize::from(t.party_size))
                .sum::<usize>(),
            3
        );
    }
}

#[test]
fn modes_larger_than_a_session_or_duplicated_are_rejected() {
    let huge = ModeRules {
        name: "huge".into(),
        team_count: 2,
        team_size: 20,
        ..duel()
    };
    assert!(Matchmaker::new(OnlineLimits::default(), vec![huge]).is_err());
    assert!(Matchmaker::new(OnlineLimits::default(), vec![duel(), duel()]).is_err());
    assert!(Matchmaker::new(OnlineLimits::default(), vec![]).is_err());
    let bad_window = ModeRules {
        base_window: 500,
        max_window: 100,
        ..duel()
    };
    assert!(Matchmaker::new(OnlineLimits::default(), vec![bad_window]).is_err());
}

#[test]
fn tick_is_deterministic() {
    let run = || {
        let mut m = mm(vec![duel()]);
        let mut state = 12345u64;
        let mut rng = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut log = Vec::new();
        for step in 0..200u64 {
            for k in 0..3 {
                let peer = step * 10 + k;
                let rating = (rng() % 3000) as i32;
                let _ = m.enqueue(peer, "p", &spec("duel", "eu", rating, 1), None, step * 1000);
            }
            for found in m.tick(step * 1000).matches {
                log.push(found.tickets().map(|t| t.id).collect::<Vec<_>>());
            }
        }
        log
    };
    assert_eq!(run(), run());
    assert!(!run().is_empty());
}

struct Outcome {
    matched_players: usize,
    expired: usize,
    spreads: Vec<(u64, i32)>,
}

fn simulate(widen: u32, seed: u64) -> Outcome {
    let rules = ModeRules {
        widen_per_second: widen,
        max_window: 1000,
        max_wait_ms: 60_000,
        ..duel()
    };
    let mut m = Matchmaker::new(
        OnlineLimits {
            max_tickets: 100_000,
            max_tickets_per_mode: 100_000,
            ..OnlineLimits::default()
        },
        vec![rules],
    )
    .unwrap();
    let mut state = seed;
    let mut rng = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut outcome = Outcome {
        matched_players: 0,
        expired: 0,
        spreads: Vec::new(),
    };
    let mut peer = 0;
    for second in 0..900u64 {
        if second < 600 {
            // 3 arrivals per second; rating ~ N(1500, ~283) as a sum of six uniforms.
            for _ in 0..3 {
                let sum: i64 = (0..6).map(|_| (rng() % 2001) as i64 - 1000).sum();
                let rating = (1500 + sum / 5).clamp(0, 3000) as i32;
                peer += 1;
                m.enqueue(
                    peer,
                    "p",
                    &spec("duel", "eu", rating, 1),
                    None,
                    second * 1000,
                )
                .unwrap();
            }
        }
        let out = m.tick(second * 1000);
        for found in out.matches {
            outcome.matched_players += found.tickets().count();
            outcome
                .spreads
                .push((found.max_wait_ms, found.rating_spread));
        }
        outcome.expired += out.expired.len();
    }
    outcome
}

fn report(label: &str, o: &Outcome) -> Vec<(usize, f64)> {
    let buckets: [(u64, u64); 5] = [
        (0, 1000),
        (1000, 5000),
        (5000, 10_000),
        (10_000, 20_000),
        (20_000, u64::MAX),
    ];
    println!(
        "{label}: matched_players={} expired={}",
        o.matched_players, o.expired
    );
    let mut means = Vec::new();
    for (lo, hi) in buckets {
        let in_bucket: Vec<i32> = o
            .spreads
            .iter()
            .filter(|(wait, _)| (lo..hi).contains(wait))
            .map(|(_, spread)| *spread)
            .collect();
        let mean =
            in_bucket.iter().map(|&s| f64::from(s)).sum::<f64>() / in_bucket.len().max(1) as f64;
        println!(
            "  wait {:>5}..{:<5} ms: matches={:>4} mean spread={:>6.1} max spread={}",
            lo,
            if hi == u64::MAX { 0 } else { hi },
            in_bucket.len(),
            mean,
            in_bucket.iter().max().copied().unwrap_or(0)
        );
        means.push((in_bucket.len(), mean));
    }
    means
}

/// Seeded population simulation: match quality (rating spread) against wait time, with and
/// without skill-window widening. Numbers are printed (`--nocapture`).
#[test]
fn match_quality_versus_wait_time_over_a_seeded_population() {
    let widening = simulate(25, 0xC0FFEE);
    let fixed = simulate(0, 0xC0FFEE);
    let wide_means = report("widening (25/s)", &widening);
    let fixed_means = report("fixed window", &fixed);

    // Every match respects the anchor's window at its wait time.
    for (wait, spread) in &widening.spreads {
        let bound = 50 + 25 * (wait / 1000).min(38);
        assert!(
            *spread as u64 <= bound.min(1000),
            "spread {spread} at wait {wait}"
        );
    }
    assert!(fixed.spreads.iter().all(|(_, s)| *s <= 50));
    // Widening trades quality for wait: longer waits give looser matches...
    let (short, long) = (wide_means[0], wide_means[2]);
    assert!(
        short.0 > 0 && long.0 > 0,
        "buckets populated: {wide_means:?}"
    );
    assert!(
        long.1 > short.1,
        "mean spread grows with wait: {short:?} vs {long:?}"
    );
    // ...but far more players get a match than with a fixed window, and fewer time out.
    assert!(widening.matched_players > fixed.matched_players);
    assert!(widening.expired < fixed.expired);
    assert!(fixed_means[0].1 <= 50.0);
    // The widening population still matches the overwhelming majority.
    assert!(
        widening.matched_players as f64 > 0.95 * 1800.0,
        "{}",
        widening.matched_players
    );
}
