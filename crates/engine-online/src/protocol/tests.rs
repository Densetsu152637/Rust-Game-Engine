use super::*;
use crate::token::MAX_TOKEN_BYTES;

fn limits() -> OnlineLimits {
    OnlineLimits::default()
}
fn decode(json: &str) -> Result<ClientEnvelope, ProtocolError> {
    ClientEnvelope::decode(json.as_bytes(), &limits())
}

#[test]
fn valid_messages_round_trip() {
    let create = ClientEnvelope {
        v: PROTOCOL_VERSION,
        id: 9,
        body: ClientBody::CreateSession(CreateSession {
            name: "Friday night".into(),
            mode: "duel".into(),
            capacity: 4,
            private: true,
            attributes: Attributes::from([("map".into(), "dust".into())]),
            candidates: Some(Blob(vec![1, 2, 3])),
        }),
    };
    let bytes = create.encode(&limits()).unwrap();
    assert_eq!(ClientEnvelope::decode(&bytes, &limits()).unwrap(), create);
    let list = decode(r#"{"v":1,"id":1,"body":{"type":"list_sessions","limit":10}}"#).unwrap();
    assert!(matches!(
        list.body,
        ClientBody::ListSessions { limit: 10, .. }
    ));
}

#[test]
fn rejects_unknown_fields_variants_versions_and_trailing_data() {
    for bad in [
        r#"{"v":1,"id":1,"body":{"type":"leave_session","session_id":1,"extra":1}}"#,
        r#"{"v":1,"id":1,"body":{"type":"nope"}}"#,
        r#"{"v":1,"id":1,"body":{"type":"leave_session","session_id":1},"x":0}"#,
        r#"{"v":1,"id":1,"id":2,"body":{"type":"leave_session","session_id":1}}"#,
        r#"{"v":1,"id":1,"body":{"type":"leave_session","session_id":-1}}"#,
        r#"{"v":1,"id":1,"body":{"type":"leave_session","session_id":1}} trailing"#,
        r#"{"v":1,"id":1,"body":{"type":"hello","token":"not base64!"}}"#,
        r#"{"v":1,"id":1,"body":{"type":"hello","token":""}}"#,
        r#"[]"#,
        "",
        "\u{0}",
    ] {
        assert!(decode(bad).is_err(), "{bad}");
    }
    assert_eq!(
        decode(r#"{"v":2,"id":1,"body":{"type":"leave_session","session_id":1}}"#),
        Err(ProtocolError::Version(2))
    );
}

#[test]
fn session_names_reject_bidi_controls_and_zero_width_characters() {
    let name = |name: &str| {
        let text = serde_json::json!({"v":1,"id":1,"body":{
            "type":"create_session","name":name,"mode":"m","capacity":2}});
        decode(&text.to_string())
    };
    assert!(name("Friday night 🎮").is_ok());
    for bad in [
        "evil\u{202E}gnp.exe",
        "a\u{200B}b",
        "a\u{200D}b",
        "a\u{2066}b",
        "\u{FEFF}lead",
    ] {
        assert!(name(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn peer_and_identity_fields_are_validated() {
    for ok in [
        r#"{"v":1,"id":1,"body":{"type":"request_relay_token","session_id":1,"peer":"bob"}}"#,
        r#"{"v":1,"id":1,"body":{"type":"request_peer_intro","session_id":1,"peer":"bob"}}"#,
        r#"{"v":1,"id":1,"body":{"type":"rotate_code","session_id":1,"epoch":1}}"#,
    ] {
        assert!(decode(ok).is_ok(), "{ok}");
    }
    let fingerprint = |bytes: usize| {
        let blob = URL_SAFE_NO_PAD.encode(vec![7u8; bytes]);
        format!(
            r#"{{"v":1,"id":1,"body":{{"type":"set_game_identity","session_id":1,"cert_sha256":"{blob}"}}}}"#
        )
    };
    assert!(decode(&fingerprint(32)).is_ok());
    assert!(decode(&fingerprint(31)).is_err());
    assert!(decode(&fingerprint(33)).is_err());
    for bad in [
        r#"{"v":1,"id":1,"body":{"type":"request_relay_token","session_id":1}}"#,
        r#"{"v":1,"id":1,"body":{"type":"request_relay_token","session_id":1,"peer":""}}"#,
        r#"{"v":1,"id":1,"body":{"type":"request_peer_intro","session_id":1,"peer":"a\nb"}}"#,
    ] {
        assert!(decode(bad).is_err(), "{bad}");
    }
}

#[test]
fn rejects_out_of_bounds_fields() {
    let big_name = "n".repeat(limits().max_name_bytes + 1);
    let cases = [
        format!(
            r#"{{"v":1,"id":1,"body":{{"type":"create_session","name":"{big_name}","mode":"m","capacity":2}}}}"#
        ),
        r#"{"v":1,"id":1,"body":{"type":"create_session","name":"a\nb","mode":"m","capacity":2}}"#.into(),
        r#"{"v":1,"id":1,"body":{"type":"create_session","name":"a","mode":"m","capacity":0}}"#.into(),
        r#"{"v":1,"id":1,"body":{"type":"create_session","name":"a","mode":"m","capacity":33}}"#.into(),
        r#"{"v":1,"id":1,"body":{"type":"create_session","name":"a","mode":"bad mode","capacity":2}}"#.into(),
        r#"{"v":1,"id":1,"body":{"type":"list_sessions","limit":0}}"#.into(),
        r#"{"v":1,"id":1,"body":{"type":"list_sessions","limit":26}}"#.into(),
        r#"{"v":1,"id":1,"body":{"type":"enqueue_ticket","mode":"m","region":"r","rating":-1}}"#.into(),
        r#"{"v":1,"id":1,"body":{"type":"enqueue_ticket","mode":"m","region":"r","rating":5,"party_size":0}}"#.into(),
        r#"{"v":1,"id":1,"body":{"type":"enqueue_ticket","mode":"m","region":"r","rating":5,"party_size":9}}"#.into(),
        r#"{"v":1,"id":1,"body":{"type":"join_session","target":{"by":"code","code":""}}}"#.into(),
    ];
    for case in cases {
        assert!(decode(&case).is_err(), "{case}");
    }
    let too_many: String = (0..=limits().max_attributes)
        .map(|i| format!(r#""k{i}":"v""#))
        .collect::<Vec<_>>()
        .join(",");
    assert!(
        decode(&format!(
            r#"{{"v":1,"id":1,"body":{{"type":"set_attributes","session_id":1,"epoch":1,"attributes":{{{too_many}}}}}}}"#
        ))
        .is_err()
    );
    let oversized = vec![b' '; limits().max_message_bytes + 1];
    assert_eq!(
        ClientEnvelope::decode(&oversized, &limits()),
        Err(ProtocolError::Oversized)
    );
}

#[test]
fn deeply_nested_input_is_rejected_without_overflowing_the_stack() {
    let deep = format!("{}{}", "[".repeat(50_000), "]".repeat(50_000));
    assert!(
        ClientEnvelope::decode(
            deep.as_bytes(),
            &OnlineLimits {
                max_message_bytes: 1024 * 1024,
                ..limits()
            }
        )
        .is_err()
    );
}

#[test]
fn blob_debug_does_not_leak_contents() {
    let text = format!("{:?}", Blob(b"super-secret-token".to_vec()));
    assert!(!text.contains("secret") && text.contains("18"));
}

#[test]
fn worst_case_session_view_fits_the_message_limit() {
    let l = limits();
    let member = |i: usize| MemberView {
        player: format!("{i:0>64}"),
        ready: true,
        host: i == 0,
        team: Some(255),
        candidates: Some(Blob(vec![0xFF; l.max_candidates_bytes])),
    };
    let view = SessionView {
        id: u64::MAX,
        name: "n".repeat(l.max_name_bytes),
        mode: "m".repeat(32),
        capacity: l.max_capacity,
        private: true,
        hosting: Hosting::Player,
        epoch: u64::MAX,
        host: Some("h".repeat(64)),
        host_fingerprint: Some(Blob(vec![0xFF; 32])),
        attributes: (0..l.max_attributes)
            .map(|i| {
                (
                    format!("{i:0>width$}", width = l.max_attribute_key_bytes),
                    "v".repeat(l.max_attribute_value_bytes),
                )
            })
            .collect(),
        members: (0..usize::from(l.max_capacity)).map(member).collect(),
        code: Some("A".repeat(16)),
    };
    let envelope = ServerEnvelope {
        v: PROTOCOL_VERSION,
        id: u32::MAX,
        body: ServerBody::Joined {
            session: view,
            join_token: Blob(vec![0xFF; MAX_TOKEN_BYTES]),
        },
    };
    let bytes = envelope.encode(&l).expect("worst case must fit");
    assert!(bytes.len() <= l.max_message_bytes);
    assert_eq!(ServerEnvelope::decode(&bytes, &l).unwrap(), envelope);
    let host_changed = ServerEnvelope {
        v: PROTOCOL_VERSION,
        id: 0,
        body: ServerBody::HostChanged {
            session_id: u64::MAX,
            epoch: u64::MAX,
            host: "h".repeat(64),
            you_are_host: true,
            candidates: Some(Blob(vec![0xFF; l.max_candidates_bytes])),
            host_fingerprint: Some(Blob(vec![0xFF; 32])),
            join_token: Some(Blob(vec![0xFF; MAX_TOKEN_BYTES])),
            state: Some(Blob(vec![0xFF; l.max_migration_state_bytes])),
            code: Some("A".repeat(16)),
        },
    };
    assert!(host_changed.encode(&l).is_ok());
}
