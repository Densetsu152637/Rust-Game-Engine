use super::*;
use crate::protocol::{CreateSession, JoinTarget, LeaveReason};

fn actor(peer: PeerId, name: &str) -> Actor {
    Actor {
        peer,
        subject: name.into(),
    }
}
fn spec(name: &str, private: bool, capacity: u16) -> CreateSession {
    CreateSession {
        name: name.into(),
        mode: "duel".into(),
        capacity,
        private,
        attributes: Attributes::from([("map".into(), "dust".into())]),
        candidates: Some(Blob(vec![peer_byte(name)])),
    }
}
fn peer_byte(name: &str) -> u8 {
    name.bytes().next().unwrap_or(0)
}
fn lobby() -> Lobby {
    Lobby::new(OnlineLimits::default())
}
fn by_id(id: SessionId) -> JoinTarget {
    JoinTarget::Id { session_id: id }
}
fn code_of(lobby: &Lobby, id: SessionId, host: PeerId) -> String {
    lobby.view(id, Some(host)).unwrap().code.unwrap()
}

#[test]
fn create_list_filter_page_and_hide_private_sessions() {
    let mut l = lobby();
    let ids: Vec<SessionId> = (1..=6)
        .map(|p| {
            l.create(
                &actor(p, &format!("p{p}")),
                &spec(&format!("room{p}"), p % 3 == 0, 4),
            )
            .unwrap_or_else(|e| panic!("{e:?}"))
        })
        .collect();
    // Peers may only host one session each (default membership cap = 1).
    assert_eq!(
        l.create(&actor(1, "p1"), &spec("again", false, 2)),
        Err(LobbyError::LimitExceeded)
    );
    // Only the public sessions (1, 2, 4, 5) are listed, in ascending ID order. IDs are random,
    // so the expected order is derived from the created IDs.
    let mut public = vec![ids[0], ids[1], ids[3], ids[4]];
    public.sort_unstable();
    let (all, next) = l.list(&SessionFilter::default(), None, 25);
    assert_eq!(all.iter().map(|s| s.id).collect::<Vec<_>>(), public);
    assert_eq!(next, None);
    // Paging by cursor.
    let (page, next) = l.list(&SessionFilter::default(), None, 3);
    assert_eq!((page.len(), next), (3, Some(public[2])));
    let (page, next) = l.list(&SessionFilter::default(), next, 3);
    assert_eq!(
        (page.iter().map(|s| s.id).collect::<Vec<_>>(), next),
        (vec![public[3]], None)
    );
    let filter = SessionFilter {
        name_prefix: Some("room4".into()),
        ..SessionFilter::default()
    };
    assert_eq!(l.list(&filter, None, 5).0.len(), 1);
    let filter = SessionFilter {
        attributes: Attributes::from([("map".into(), "other".into())]),
        ..SessionFilter::default()
    };
    assert!(l.list(&filter, None, 5).0.is_empty());
    let filter = SessionFilter {
        mode: Some("ffa".into()),
        ..SessionFilter::default()
    };
    assert!(l.list(&filter, None, 5).0.is_empty());
    assert_eq!(ids.len(), 6);
    l.check_invariants().unwrap();
}

#[test]
fn has_space_filter_and_capacity_are_enforced() {
    let mut l = lobby();
    let id = l.create(&actor(1, "a"), &spec("r", false, 2)).unwrap();
    l.join(&actor(2, "b"), &by_id(id), None).unwrap();
    let filter = SessionFilter {
        has_space: true,
        ..SessionFilter::default()
    };
    assert!(l.list(&filter, None, 5).0.is_empty());
    assert_eq!(
        l.join(&actor(3, "c"), &by_id(id), None),
        Err(LobbyError::Full)
    );
    l.leave(2, id).unwrap();
    assert_eq!(l.list(&filter, None, 5).0.len(), 1);
    assert_eq!(l.leave(2, id), Err(LobbyError::NotFound));
    l.check_invariants().unwrap();
}

#[test]
fn private_sessions_join_only_by_code_and_do_not_leak_existence() {
    let mut l = lobby();
    let id = l
        .create(&actor(1, "host"), &spec("secret", true, 4))
        .unwrap();
    let code = code_of(&l, id, 1);
    assert_eq!(code.len(), CODE_LEN);
    // By id: indistinguishable from a session that does not exist.
    assert_eq!(
        l.join(&actor(2, "b"), &by_id(id), None),
        Err(LobbyError::NotFound)
    );
    assert_eq!(
        l.join(&actor(2, "b"), &by_id(999), None),
        Err(LobbyError::NotFound)
    );
    // Wrong, malformed and truncated codes.
    let bad_codes = [
        String::new(),
        "AAAA".to_owned(),
        "A".repeat(CODE_LEN),
        code[..CODE_LEN - 1].to_owned(),
        format!("{code}A"),
    ];
    for bad in bad_codes {
        let target = JoinTarget::Code { code: bad.clone() };
        assert_eq!(
            l.join(&actor(2, "b"), &target, None),
            Err(LobbyError::NotFound),
            "{bad}"
        );
    }
    // Only the host's view carries the code.
    assert!(l.view(id, Some(2)).unwrap().code.is_none());
    assert!(l.view(id, None).unwrap().code.is_none());
    // Lowercase input is accepted and normalised.
    let target = JoinTarget::Code {
        code: code.to_lowercase(),
    };
    assert_eq!(l.join(&actor(2, "b"), &target, None), Ok(id));
    l.check_invariants().unwrap();
}

#[test]
fn join_codes_are_unique_high_entropy_and_use_the_alphabet() {
    let mut l = Lobby::new(OnlineLimits {
        max_sessions: 600,
        ..OnlineLimits::default()
    });
    let mut seen = BTreeSet::new();
    for p in 1..=500u64 {
        let id = l
            .create(&actor(p, &format!("p{p}")), &spec("r", true, 2))
            .unwrap();
        let code = code_of(&l, id, p);
        assert!(code.bytes().all(|b| ALPHABET.contains(&b)));
        assert!(seen.insert(code));
    }
}

#[test]
fn join_rejects_duplicates_and_enforces_membership_limits() {
    let mut l = lobby();
    let a = l.create(&actor(1, "a"), &spec("r1", false, 4)).unwrap();
    let b = l.create(&actor(2, "b"), &spec("r2", false, 4)).unwrap();
    // Peer 3 can join one session, not two.
    l.join(&actor(3, "c"), &by_id(a), None).unwrap();
    assert_eq!(
        l.join(&actor(3, "c"), &by_id(b), None),
        Err(LobbyError::LimitExceeded)
    );
    // Joining the same session twice, or a second peer with the same subject, conflicts.
    assert_eq!(
        l.join(&actor(3, "c"), &by_id(a), None),
        Err(LobbyError::LimitExceeded)
    );
    assert_eq!(
        l.join(&actor(4, "c"), &by_id(a), None),
        Err(LobbyError::Conflict)
    );
    l.check_invariants().unwrap();
}

#[test]
fn host_only_operations_reject_members_and_stale_epochs() {
    let mut l = lobby();
    let id = l.create(&actor(1, "host"), &spec("r", false, 4)).unwrap();
    l.join(&actor(2, "bob"), &by_id(id), None).unwrap();
    l.join(&actor(3, "cat"), &by_id(id), None).unwrap();
    let epoch = l.epoch(id).unwrap();
    // A member cannot kick, set attributes or upload migration state.
    assert_eq!(l.kick(2, id, epoch, "cat"), Err(LobbyError::Forbidden));
    assert_eq!(
        l.set_attributes(2, id, epoch, &Attributes::new()),
        Err(LobbyError::Forbidden)
    );
    assert_eq!(
        l.upload_state(2, id, epoch, b"x"),
        Err(LobbyError::Forbidden)
    );
    // Non-members learn nothing.
    assert_eq!(l.kick(9, id, epoch, "cat"), Err(LobbyError::NotFound));
    // Stale epoch beats the role check.
    assert_eq!(l.kick(1, id, epoch + 1, "cat"), Err(LobbyError::StaleEpoch));
    assert_eq!(l.kick(1, id, epoch, "nobody"), Err(LobbyError::NotFound));
    assert!(matches!(
        l.kick(1, id, epoch, "host"),
        Err(LobbyError::Invalid(_))
    ));
    l.drain_events();
    l.kick(1, id, epoch, "cat").unwrap();
    let events = l.drain_events();
    assert!(events.iter().any(|e| e.recipients == vec![3]
        && matches!(e.body, ServerBody::Kicked { session_id } if session_id == id)));
    assert!(events.iter().any(|e| matches!(
        &e.body,
        ServerBody::MemberLeft { reason: LeaveReason::Kicked, player, .. } if player == "cat"
    )));
    assert!(!l.is_member(3, id));
    l.set_attributes(
        1,
        id,
        epoch,
        &Attributes::from([("map".into(), "ice".into())]),
    )
    .unwrap();
    assert_eq!(l.view(id, None).unwrap().attributes["map"], "ice");
    l.check_invariants().unwrap();
}

#[test]
fn candidates_and_ready_are_per_member_and_broadcast() {
    let mut l = lobby();
    let id = l.create(&actor(1, "host"), &spec("r", false, 4)).unwrap();
    l.join(&actor(2, "bob"), &by_id(id), Some(&Blob(vec![7, 7])))
        .unwrap();
    l.drain_events();
    l.set_candidates(2, id, &Blob(vec![9; 100])).unwrap();
    l.set_ready(2, id, true).unwrap();
    let events = l.drain_events();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e.recipients == vec![1]));
    let view = l.view(id, Some(1)).unwrap();
    let bob = view.members.iter().find(|m| m.player == "bob").unwrap();
    assert!(bob.ready);
    assert_eq!(bob.candidates, Some(Blob(vec![9; 100])));
    assert_eq!(
        l.set_candidates(
            2,
            id,
            &Blob(vec![0; OnlineLimits::default().max_candidates_bytes + 1])
        ),
        Err(LobbyError::Invalid("candidates size"))
    );
}

#[test]
fn host_loss_elects_lowest_rtt_then_earliest_join_and_fences_the_epoch() {
    let mut l = lobby();
    let id = l.create(&actor(1, "host"), &spec("r", false, 8)).unwrap();
    for (peer, name) in [(2, "slow"), (3, "fast"), (4, "also_fast")] {
        l.join(
            &actor(peer, name),
            &by_id(id),
            Some(&Blob(vec![peer as u8; 4])),
        )
        .unwrap();
    }
    l.set_rtt(2, 120);
    l.set_rtt(3, 25);
    l.set_rtt(4, 25);
    assert_eq!(l.upload_state(1, id, 1, b"world-state-v7"), Ok(()));
    l.drain_events();

    l.peer_gone(1);
    assert_eq!(l.host(id), Some(3), "tie on RTT broken by earlier join");
    assert_eq!(l.epoch(id), Some(2));
    let events = l.drain_events();
    let changed: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.body {
            ServerBody::HostChanged {
                epoch,
                host,
                you_are_host,
                candidates,
                state,
                ..
            } => Some((
                e.recipients.clone(),
                *epoch,
                host.clone(),
                *you_are_host,
                candidates.clone(),
                state.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(changed.len(), 3, "every remaining member is told");
    for (recipients, epoch, host, you, candidates, state) in &changed {
        assert_eq!((*epoch, host.as_str()), (2, "fast"));
        assert_eq!(*you, recipients == &vec![3]);
        assert_eq!(*candidates, Some(Blob(vec![3; 4])));
        // Only the new host receives the migrated state.
        assert_eq!(state.is_some(), *you);
    }
    assert!(
        changed
            .iter()
            .any(|c| c.5 == Some(Blob(b"world-state-v7".to_vec())))
    );
    l.check_invariants().unwrap();
}

#[test]
fn deposed_host_is_fenced_by_the_epoch() {
    let mut l = lobby();
    let id = l
        .create(&actor(1, "old_host"), &spec("r", true, 4))
        .unwrap();
    l.join(&actor(2, "next"), &by_id(id), None).unwrap_err(); // private: by id fails
    let code = code_of(&l, id, 1);
    l.join(&actor(2, "next"), &JoinTarget::Code { code }, None)
        .unwrap();
    l.set_rtt(1, 10);
    l.set_rtt(2, 50);
    l.force_migrate(id).unwrap();
    assert_eq!(l.host(id), Some(2));
    assert_eq!(l.epoch(id), Some(2));
    assert!(l.is_member(1, id), "deposed host is still a member");
    // Every host-only action by the old host with its old epoch is stale...
    assert_eq!(l.kick(1, id, 1, "next"), Err(LobbyError::StaleEpoch));
    assert_eq!(
        l.set_attributes(1, id, 1, &Attributes::new()),
        Err(LobbyError::StaleEpoch)
    );
    assert_eq!(
        l.upload_state(1, id, 1, b"stale"),
        Err(LobbyError::StaleEpoch)
    );
    // ...and even with the new epoch it is merely a member.
    assert_eq!(l.kick(1, id, 2, "next"), Err(LobbyError::Forbidden));
    assert_eq!(
        l.upload_state(1, id, 2, b"forged"),
        Err(LobbyError::Forbidden)
    );
    // The new host works, and sees the join code.
    assert_eq!(l.upload_state(2, id, 2, b"fresh"), Ok(()));
    assert!(l.view(id, Some(2)).unwrap().code.is_some());
    assert!(l.view(id, Some(1)).unwrap().code.is_none());
    // A sole member cannot be force-migrated away from itself.
    let solo = l.create(&actor(5, "solo"), &spec("s", false, 2)).unwrap();
    assert_eq!(l.force_migrate(solo), Err(LobbyError::Conflict));
    assert_eq!(l.epoch(solo), Some(1));
    l.check_invariants().unwrap();
}

#[test]
fn last_member_leaving_closes_the_session_and_discards_state() {
    let mut l = lobby();
    let id = l.create(&actor(1, "a"), &spec("r", false, 2)).unwrap();
    l.upload_state(1, id, 1, b"x").unwrap();
    l.peer_gone(1);
    assert_eq!(l.session_count(), 0);
    let again = l.create(&actor(1, "a"), &spec("r", false, 2)).unwrap();
    assert_ne!(again, id, "a closed session's id is not handed out again");
    l.check_invariants().unwrap();
}

#[test]
fn matched_sessions_assign_teams_and_pick_a_low_rtt_host_or_none() {
    let members = |hosting| MatchedSession {
        mode: "duel".into(),
        region: "eu".into(),
        hosting,
        members: vec![
            MatchedMember {
                peer: 1,
                subject: "a".into(),
                team: 0,
                candidates: vec![],
                rtt_ms: Some(80),
            },
            MatchedMember {
                peer: 2,
                subject: "b".into(),
                team: 1,
                candidates: vec![1],
                rtt_ms: Some(20),
            },
        ],
    };
    let mut l = lobby();
    let id = l.create_matched(&members(Hosting::Player)).unwrap();
    assert_eq!(l.host(id), Some(2));
    let view = l.view(id, None).unwrap();
    assert_eq!(
        view.members.iter().map(|m| m.team).collect::<Vec<_>>(),
        vec![Some(0), Some(1)]
    );
    assert!(view.private && view.code.is_none());
    let dedicated = l.create_matched(&members(Hosting::Dedicated));
    // Peers 1 and 2 already hold their one membership.
    assert_eq!(dedicated, Err(LobbyError::LimitExceeded));
    l.peer_gone(1);
    l.peer_gone(2);
    let id = l.create_matched(&members(Hosting::Dedicated)).unwrap();
    assert_eq!(l.host(id), None);
    // Dedicated sessions have no host to migrate to and cannot be force-migrated.
    assert!(l.force_migrate(id).is_err());
    assert_eq!(l.kick(1, id, 1, "b"), Err(LobbyError::Forbidden));
    l.peer_gone(1);
    assert_eq!(l.epoch(id), Some(1), "no migration for dedicated sessions");
    l.check_invariants().unwrap();
}

fn by_code(code: &str) -> JoinTarget {
    JoinTarget::Code { code: code.into() }
}

#[test]
fn session_ids_are_unguessable_unique_and_json_safe() {
    let limits = OnlineLimits {
        max_sessions: 300,
        ..OnlineLimits::default()
    };
    let mut l = Lobby::new(limits.clone());
    let mut seen = BTreeSet::new();
    for p in 1..=200u64 {
        let id = l
            .create(&actor(p, &format!("p{p}")), &spec("r", false, 2))
            .unwrap();
        assert!(id != 0 && id <= MAX_SESSION_ID);
        assert!(seen.insert(id));
    }
    assert!(
        *seen.iter().max().unwrap() > 1_000_000,
        "IDs are random, not a counter"
    );
    // A restarted or sibling instance does not hand out the IDs of this one.
    let mut other = Lobby::new(limits);
    let id = other.create(&actor(1, "a"), &spec("r", false, 2)).unwrap();
    assert!(!seen.contains(&id));
}

#[test]
fn kick_is_sticky_bounded_and_rotates_the_join_code() {
    let mut l = Lobby::new(OnlineLimits {
        max_kicked_per_session: 2,
        ..OnlineLimits::default()
    });
    let id = l.create(&actor(1, "host"), &spec("r", true, 8)).unwrap();
    let old_code = code_of(&l, id, 1);
    for (peer, name) in [(2, "b"), (3, "c"), (4, "d")] {
        l.join(&actor(peer, name), &by_code(&old_code), None)
            .unwrap();
    }
    l.drain_events();
    l.kick(1, id, 1, "b").unwrap();
    // Only the host learns the new code.
    let rotated: Vec<_> = l
        .drain_events()
        .into_iter()
        .filter_map(|e| match e.body {
            ServerBody::CodeChanged { code, .. } => Some((e.recipients, code)),
            _ => None,
        })
        .collect();
    assert_eq!(rotated.len(), 1);
    assert_eq!(rotated[0].0, vec![1]);
    let new_code = rotated[0].1.clone();
    assert_ne!(new_code, old_code);
    assert_eq!(code_of(&l, id, 1), new_code);
    // The old code is dead for everybody; the kicked subject is refused even with the new one.
    assert_eq!(
        l.join(&actor(9, "x"), &by_code(&old_code), None),
        Err(LobbyError::NotFound)
    );
    assert_eq!(
        l.join(&actor(2, "b"), &by_code(&new_code), None),
        Err(LobbyError::Kicked)
    );
    // The kick list is bounded: past two entries the oldest ban is forgotten.
    l.kick(1, id, 1, "c").unwrap();
    l.kick(1, id, 1, "d").unwrap();
    let code = code_of(&l, id, 1);
    for (peer, name) in [(3, "c"), (4, "d")] {
        assert_eq!(
            l.join(&actor(peer, name), &by_code(&code), None),
            Err(LobbyError::Kicked)
        );
    }
    assert!(l.join(&actor(2, "b"), &by_code(&code), None).is_ok());
    l.check_invariants().unwrap();

    // Public sessions have no code to rotate, but the ban holds all the same.
    let open = l.create(&actor(5, "host2"), &spec("o", false, 4)).unwrap();
    l.join(&actor(6, "e"), &by_id(open), None).unwrap();
    l.drain_events();
    l.kick(5, open, 1, "e").unwrap();
    assert!(
        !l.drain_events()
            .iter()
            .any(|e| matches!(e.body, ServerBody::CodeChanged { .. }))
    );
    assert_eq!(
        l.join(&actor(6, "e"), &by_id(open), None),
        Err(LobbyError::Kicked)
    );
}

#[test]
fn rotate_code_is_host_only_and_needs_a_code() {
    let mut l = lobby();
    let id = l.create(&actor(1, "host"), &spec("r", true, 4)).unwrap();
    let old = code_of(&l, id, 1);
    l.join(&actor(2, "bob"), &by_code(&old), None).unwrap();
    assert_eq!(l.rotate_code(2, id, 1), Err(LobbyError::Forbidden));
    assert_eq!(l.rotate_code(9, id, 1), Err(LobbyError::NotFound));
    assert_eq!(l.rotate_code(1, id, 2), Err(LobbyError::StaleEpoch));
    let new = l.rotate_code(1, id, 1).unwrap();
    assert_ne!(new, old);
    assert_eq!(code_of(&l, id, 1), new);
    assert_eq!(
        l.join(&actor(3, "carol"), &by_code(&old), None),
        Err(LobbyError::NotFound)
    );
    assert!(l.join(&actor(3, "carol"), &by_code(&new), None).is_ok());
    let public = l.create(&actor(5, "p"), &spec("pub", false, 2)).unwrap();
    assert!(matches!(
        l.rotate_code(5, public, 1),
        Err(LobbyError::Invalid(_))
    ));
    l.check_invariants().unwrap();
}

#[test]
fn host_migration_rotates_the_code_and_announces_the_new_hosts_fingerprint() {
    let mut l = lobby();
    let id = l.create(&actor(1, "old"), &spec("r", true, 4)).unwrap();
    let old = code_of(&l, id, 1);
    l.join(&actor(2, "next"), &by_code(&old), None).unwrap();
    l.join(&actor(3, "other"), &by_code(&old), None).unwrap();
    l.set_rtt(2, 10);
    l.set_rtt(3, 50);
    // A member registers the fingerprint its game server would present as host. Only the
    // current host's registration is announced.
    assert_eq!(
        l.set_game_identity(9, id, [0; 32]),
        Err(LobbyError::NotFound)
    );
    l.drain_events();
    l.set_game_identity(2, id, [0xAB; 32]).unwrap();
    assert!(l.drain_events().is_empty());
    assert_eq!(l.view(id, None).unwrap().host_fingerprint, None);

    l.force_migrate(id).unwrap();
    let changed: Vec<_> = l
        .drain_events()
        .into_iter()
        .filter_map(|e| match e.body {
            ServerBody::HostChanged {
                host,
                you_are_host,
                host_fingerprint,
                code,
                ..
            } => Some((e.recipients, host, you_are_host, host_fingerprint, code)),
            _ => None,
        })
        .collect();
    assert_eq!(changed.len(), 3);
    for (recipients, host, you_are_host, fingerprint, code) in &changed {
        assert_eq!(host, "next");
        assert_eq!(*fingerprint, Some(Blob(vec![0xAB; 32])));
        assert_eq!(*you_are_host, recipients == &vec![2]);
        assert_eq!(code.is_some(), *you_are_host);
        if let Some(code) = code {
            assert_ne!(*code, old, "the code is rotated at every host change");
            assert_eq!(*code, code_of(&l, id, 2));
        }
    }
    assert_eq!(
        l.join(&actor(9, "late"), &by_code(&old), None),
        Err(LobbyError::NotFound),
        "the deposed host's copy of the code is dead"
    );
    assert_eq!(
        l.view(id, None).unwrap().host_fingerprint,
        Some(Blob(vec![0xAB; 32]))
    );
    // The new host changing its identity is announced to everybody else.
    l.set_game_identity(2, id, [0xCD; 32]).unwrap();
    let announced = l.drain_events();
    assert_eq!(announced.len(), 1);
    assert_eq!(announced[0].recipients, vec![1, 3]);
    assert!(matches!(
        &announced[0].body,
        ServerBody::HostIdentityChanged { host_fingerprint, epoch: 2, .. }
            if *host_fingerprint == Blob(vec![0xCD; 32])
    ));
    l.check_invariants().unwrap();
}

#[test]
fn pair_intro_secrets_belong_to_one_pair_and_change_with_a_rejoin() {
    let mut l = lobby();
    let id = l.create(&actor(1, "alice"), &spec("r", false, 4)).unwrap();
    l.join(&actor(2, "bob"), &by_id(id), None).unwrap();
    l.join(&actor(3, "carol"), &by_id(id), None).unwrap();
    let ab = l.pair_intro(1, id, "bob").unwrap();
    let ba = l.pair_intro(2, id, "alice").unwrap();
    assert_eq!(
        ab.punch_secret, ba.punch_secret,
        "both sides derive the same secret"
    );
    assert_eq!((ab.peer.as_str(), ba.peer.as_str()), ("bob", "alice"));
    assert_eq!(ba.candidates, Some(Blob(vec![b'r'])));
    assert!(
        !ab.controlling && ba.controlling,
        "the host is the controlled side"
    );
    let ac = l.pair_intro(1, id, "carol").unwrap();
    let bc = l.pair_intro(2, id, "carol").unwrap();
    let cb = l.pair_intro(3, id, "bob").unwrap();
    assert_eq!(bc.punch_secret, cb.punch_secret);
    assert!(bc.controlling != cb.controlling);
    assert!(
        !bc.controlling,
        "between two joiners the later one controls"
    );
    assert!(cb.controlling);
    // Three different pairs, three different secrets; carol can only ever ask for her own.
    let secrets = [ab.punch_secret, ac.punch_secret, bc.punch_secret];
    assert!(secrets[0] != secrets[1] && secrets[0] != secrets[2] && secrets[1] != secrets[2]);
    let ca = l.pair_intro(3, id, "alice").unwrap();
    assert_eq!(ca.punch_secret, ac.punch_secret);
    assert_ne!(ca.punch_secret, ab.punch_secret);
    // Errors reveal nothing beyond "not found".
    assert!(matches!(
        l.pair_intro(1, id, "nobody"),
        Err(LobbyError::NotFound)
    ));
    assert!(matches!(
        l.pair_intro(9, id, "alice"),
        Err(LobbyError::NotFound)
    ));
    assert!(matches!(
        l.pair_intro(1, id, "alice"),
        Err(LobbyError::Invalid(_))
    ));
    assert!(matches!(
        l.pair_intro(1, 12345, "bob"),
        Err(LobbyError::NotFound)
    ));
    // Leaving and rejoining gives a fresh secret; another lobby (another server key) differs.
    l.leave(2, id).unwrap();
    l.join(&actor(5, "bob"), &by_id(id), None).unwrap();
    assert_ne!(
        l.pair_intro(1, id, "bob").unwrap().punch_secret,
        ab.punch_secret
    );
    let mut elsewhere = lobby();
    let other = elsewhere
        .create(&actor(1, "alice"), &spec("r", false, 4))
        .unwrap();
    elsewhere
        .join(&actor(2, "bob"), &by_id(other), None)
        .unwrap();
    assert_ne!(
        elsewhere.pair_intro(1, other, "bob").unwrap().punch_secret,
        ab.punch_secret
    );
    // The secret never shows up in debug output.
    let rendered = format!("{ab:?}");
    assert!(!rendered.contains("secret") && !rendered.contains(&format!("{:?}", ab.punch_secret)));
}

#[test]
fn session_count_is_bounded() {
    let mut l = Lobby::new(OnlineLimits {
        max_sessions: 3,
        ..OnlineLimits::default()
    });
    for p in 1..=3 {
        l.create(&actor(p, &format!("p{p}")), &spec("r", false, 2))
            .unwrap();
    }
    assert_eq!(
        l.create(&actor(4, "p4"), &spec("r", false, 2)),
        Err(LobbyError::LimitExceeded)
    );
    assert!(!l.has_capacity_for_session());
}
