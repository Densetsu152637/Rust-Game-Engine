use super::*;

const NOW: u64 = 1_800_000_000;

fn issuer(key_id: &str) -> TokenIssuer {
    TokenIssuer::from_pkcs8(
        key_id,
        "issuer.test",
        &TokenIssuer::generate_pkcs8().unwrap(),
        3600,
    )
    .unwrap()
}
fn request(cert: CertFingerprint) -> TokenRequest<'static> {
    TokenRequest {
        audience: "svc",
        subject: "alice",
        session: Some(7),
        cert_sha256: cert,
        lifetime_secs: 60,
        scopes: vec![
            Scope::Connect,
            Scope::JoinSession {
                session: 7,
                epoch: 2,
            },
        ],
    }
}
fn verifier(issuer: &TokenIssuer) -> TokenVerifier {
    TokenVerifier::new(VerifierConfig::default(), [issuer.trusted_key()]).unwrap()
}
fn expect<'a>(scope: &'a Scope, cert: &'a CertFingerprint, single_use: bool) -> Expect<'a> {
    Expect {
        audience: "svc",
        scope,
        cert_sha256: cert,
        single_use,
    }
}
fn expect_for<'a>(audience: &'a str, scope: &'a Scope, cert: &'a CertFingerprint) -> Expect<'a> {
    Expect {
        audience,
        scope,
        cert_sha256: cert,
        single_use: false,
    }
}

#[test]
fn round_trip_preserves_every_claim() {
    let signer = issuer("k1");
    let cert = fingerprint(b"cert");
    let token = signer.issue(&request(cert), NOW).unwrap();
    assert!(token.len() <= MAX_TOKEN_BYTES);
    let verified = verifier(&signer)
        .verify(&token, &expect(&Scope::Connect, &cert, false), NOW + 1)
        .unwrap();
    let claims = verified.claims;
    assert_eq!(claims.subject, "alice");
    assert_eq!(claims.session, Some(7));
    assert_eq!((claims.issued_at, claims.expires_at), (NOW, NOW + 60));
    assert_eq!(claims.scopes.len(), 2);
    // The encoding is canonical: parse then re-encode reproduces the signed payload.
    let (parsed, payload, _) = parse(&token).unwrap();
    assert_eq!(parsed.encode_payload().unwrap(), payload);
}

#[test]
fn rejects_expired_future_and_overlong_tokens() {
    let signer = issuer("k1");
    let cert = fingerprint(b"cert");
    let token = signer.issue(&request(cert), NOW).unwrap();
    let v = verifier(&signer);
    let e = expect(&Scope::Connect, &cert, false);
    assert_eq!(v.verify(&token, &e, NOW + 60 + 29).map(|_| ()), Ok(()));
    assert_eq!(
        v.verify(&token, &e, NOW + 60 + 30).unwrap_err(),
        TokenError::Expired
    );
    assert_eq!(
        v.verify(&token, &e, NOW - 31).unwrap_err(),
        TokenError::NotYetValid
    );
    let long = TokenVerifier::new(
        VerifierConfig {
            max_lifetime_secs: 30,
            ..VerifierConfig::default()
        },
        [signer.trusted_key()],
    )
    .unwrap();
    assert_eq!(
        long.verify(&token, &e, NOW).unwrap_err(),
        TokenError::LifetimeTooLong
    );
    assert!(
        signer
            .issue(
                &TokenRequest {
                    lifetime_secs: 3601,
                    ..request(cert)
                },
                NOW
            )
            .is_err()
    );
}

#[test]
fn rejects_wrong_audience_scope_key_issuer_and_certificate() {
    let signer = issuer("k1");
    let other = issuer("k1");
    let cert = fingerprint(b"cert");
    let token = signer.issue(&request(cert), NOW).unwrap();
    let v = verifier(&signer);
    let mut e = expect(&Scope::Connect, &cert, false);
    e.audience = "other";
    assert_eq!(v.verify(&token, &e, NOW), Err(TokenError::WrongAudience));
    let missing = Scope::Relay {
        session: 7,
        channel: [1; 16],
        party: RelayParty::A,
    };
    assert_eq!(
        v.verify(&token, &expect(&missing, &cert, false), NOW),
        Err(TokenError::MissingScope)
    );
    let wrong_epoch = Scope::JoinSession {
        session: 7,
        epoch: 3,
    };
    assert_eq!(
        v.verify(&token, &expect(&wrong_epoch, &cert, false), NOW),
        Err(TokenError::MissingScope)
    );
    let stranger = fingerprint(b"another certificate");
    assert_eq!(
        v.verify(&token, &expect(&Scope::Connect, &stranger, false), NOW),
        Err(TokenError::WrongCertificate)
    );
    // Same key id, different key material: signature check fails.
    assert_eq!(
        verifier(&other).verify(&token, &expect(&Scope::Connect, &cert, false), NOW),
        Err(TokenError::BadSignature)
    );
    // Unknown key id.
    let renamed = verifier(&issuer("k2"));
    assert_eq!(
        renamed.verify(&token, &expect(&Scope::Connect, &cert, false), NOW),
        Err(TokenError::UnknownKey)
    );
    // A trusted key may only assert its configured issuer.
    let pinned = TrustedKey::new("k1", "someone.else", *signer.trusted_key().public_key()).unwrap();
    let v = TokenVerifier::new(VerifierConfig::default(), [pinned]).unwrap();
    assert_eq!(
        v.verify(&token, &expect(&Scope::Connect, &cert, false), NOW),
        Err(TokenError::WrongIssuer)
    );
}

#[test]
fn every_single_byte_tamper_is_rejected() {
    let signer = issuer("k1");
    let cert = fingerprint(b"cert");
    let token = signer.issue(&request(cert), NOW).unwrap();
    let v = verifier(&signer);
    let e = expect(&Scope::Connect, &cert, false);
    assert!(v.verify(&token, &e, NOW).is_ok());
    for i in 0..token.len() {
        for bit in [0x01, 0x80] {
            let mut bad = token.clone();
            bad[i] ^= bit;
            assert!(v.verify(&bad, &e, NOW).is_err(), "byte {i} bit {bit:#x}");
        }
    }
    for len in 0..token.len() {
        assert!(v.verify(&token[..len], &e, NOW).is_err(), "truncated {len}");
    }
    let mut extended = token.clone();
    extended.push(0);
    assert!(v.verify(&extended, &e, NOW).is_err());
}

#[test]
fn single_use_tokens_are_consumed_only_after_all_checks_pass() {
    let signer = issuer("k1");
    let cert = fingerprint(b"cert");
    let token = signer.issue(&request(cert), NOW).unwrap();
    let v = verifier(&signer);
    let stranger = fingerprint(b"stranger");
    // A failed attempt (wrong certificate) must not burn the token for its owner.
    assert!(
        v.verify(&token, &expect(&Scope::Connect, &stranger, true), NOW)
            .is_err()
    );
    assert_eq!(v.replay_entries(), 0);
    assert!(
        v.verify(&token, &expect(&Scope::Connect, &cert, true), NOW)
            .is_ok()
    );
    assert_eq!(
        v.verify(&token, &expect(&Scope::Connect, &cert, true), NOW),
        Err(TokenError::Replayed)
    );
    // Entries disappear after the token can no longer verify.
    let later = signer.issue(&request(cert), NOW + 1000).unwrap();
    assert!(
        v.verify(&later, &expect(&Scope::Connect, &cert, true), NOW + 1000)
            .is_ok()
    );
    assert_eq!(v.replay_entries(), 1);
}

#[test]
fn replay_cache_is_bounded_and_fails_closed() {
    let signer = issuer("k1");
    let v = TokenVerifier::new(
        VerifierConfig {
            replay_capacity: 3,
            ..VerifierConfig::default()
        },
        [signer.trusted_key()],
    )
    .unwrap();
    // Three different certificates fill the cache; a fourth is refused (fail closed).
    let certs = [
        fingerprint(b"cert-1"),
        fingerprint(b"cert-2"),
        fingerprint(b"cert-3"),
        fingerprint(b"cert-4"),
    ];
    for cert in &certs[..3] {
        let token = signer.issue(&request(*cert), NOW).unwrap();
        assert!(
            v.verify(&token, &expect(&Scope::Connect, cert, true), NOW)
                .is_ok()
        );
    }
    let token = signer.issue(&request(certs[3]), NOW).unwrap();
    assert_eq!(
        v.verify(&token, &expect(&Scope::Connect, &certs[3], true), NOW),
        Err(TokenError::ReplayCacheFull)
    );
    assert_eq!(v.replay_entries(), 3);
    // Once the earlier tokens expire (plus skew) capacity returns.
    let fresh = signer.issue(&request(certs[3]), NOW + 200).unwrap();
    assert!(
        v.verify(&fresh, &expect(&Scope::Connect, &certs[3], true), NOW + 200)
            .is_ok()
    );
}

/// L4: one certificate used to be able to fill the global replay cache, which made every
/// other certificate's single-use tokens fail until the entries expired (up to 24 h).
#[test]
fn one_fingerprint_cannot_fill_the_replay_cache_for_everyone() {
    let signer = issuer("k1");
    let v = TokenVerifier::new(
        VerifierConfig {
            replay_capacity: 6,
            ..VerifierConfig::default()
        },
        [signer.trusted_key()],
    )
    .unwrap();
    let (a, b) = (fingerprint(b"cert-a"), fingerprint(b"cert-b"));
    let expect_a = expect(&Scope::Connect, &a, true);
    for _ in 0..10 {
        let token = signer.issue(&request(a), NOW).unwrap();
        let _ = v.verify(&token, &expect_a, NOW);
    }
    assert!(v.replay_entries() <= 6);
    let token = signer.issue(&request(b), NOW).unwrap();
    assert!(
        v.verify(&token, &expect(&Scope::Connect, &b, true), NOW)
            .is_ok(),
        "another certificate's login is unaffected"
    );
}

#[test]
fn a_fingerprint_over_its_share_evicts_only_its_own_oldest_nonce() {
    let signer = issuer("k1");
    let v = TokenVerifier::new(
        VerifierConfig {
            replay_capacity: 100,
            replay_per_fingerprint: 3,
            ..VerifierConfig::default()
        },
        [signer.trusted_key()],
    )
    .unwrap();
    let (a, b) = (fingerprint(b"cert-a"), fingerprint(b"cert-b"));
    let mine: Vec<Vec<u8>> = (0..5)
        .map(|_| signer.issue(&request(a), NOW).unwrap())
        .collect();
    let theirs = signer.issue(&request(b), NOW).unwrap();
    let e_a = expect(&Scope::Connect, &a, true);
    let e_b = expect(&Scope::Connect, &b, true);
    assert!(v.verify(&theirs, &e_b, NOW).is_ok());
    for token in &mine {
        assert!(v.verify(token, &e_a, NOW).is_ok());
    }
    assert_eq!(v.replay_entries_for(&a), 3, "capped at its share");
    assert_eq!(
        v.replay_entries_for(&b),
        1,
        "the other fingerprint is untouched"
    );
    // Recent tokens stay replay-protected; only the oldest were forgotten.
    assert_eq!(v.verify(&mine[4], &e_a, NOW), Err(TokenError::Replayed));
    assert_eq!(v.verify(&theirs, &e_b, NOW), Err(TokenError::Replayed));
    assert!(
        v.verify(&mine[0], &e_a, NOW).is_ok(),
        "the evicted nonce is the owner's own oldest"
    );
    assert!(v.replay_entries() <= 4);
}

#[test]
fn relay_credentials_are_pair_scoped_bearer_tokens_without_certificate_binding() {
    let signer = issuer("k1");
    let v = verifier(&signer);
    let scope = Scope::Relay {
        session: 9,
        channel: [5; 16],
        party: RelayParty::B,
    };
    let mint = |scopes: Vec<Scope>, audience: &'static str| {
        signer
            .issue(
                &TokenRequest {
                    audience,
                    subject: "bob",
                    session: Some(9),
                    cert_sha256: fingerprint(b"bob-cert"),
                    lifetime_secs: 60,
                    scopes,
                },
                NOW,
            )
            .unwrap()
    };
    let token = mint(vec![scope.clone()], "relay");
    let claims = v.verify_relay(&token, "relay", NOW + 1).unwrap();
    assert_eq!(
        (
            claims.session,
            claims.channel,
            claims.party,
            claims.expires_at
        ),
        (9, [5; 16], RelayParty::B, NOW + 60)
    );
    assert_eq!(claims.subject, "bob");
    // Retransmitted allocate requests present the credential repeatedly.
    assert!(v.verify_relay(&token, "relay", NOW + 2).is_ok());
    assert_eq!(v.replay_entries(), 0);
    // The exact scope (channel and party) is part of what the signature covers.
    let cert = fingerprint(b"bob-cert");
    assert!(
        v.verify(&token, &expect_for("relay", &scope, &cert), NOW)
            .is_ok()
    );
    let other_party = Scope::Relay {
        session: 9,
        channel: [5; 16],
        party: RelayParty::A,
    };
    assert_eq!(
        v.verify(&token, &expect_for("relay", &other_party, &cert), NOW),
        Err(TokenError::MissingScope)
    );
    let other_channel = Scope::Relay {
        session: 9,
        channel: [6; 16],
        party: RelayParty::B,
    };
    assert_eq!(
        v.verify(&token, &expect_for("relay", &other_channel, &cert), NOW),
        Err(TokenError::MissingScope)
    );
    // Audience, expiry, signature and scope are still enforced.
    assert_eq!(
        v.verify_relay(&token, "game", NOW).unwrap_err(),
        TokenError::WrongAudience
    );
    assert_eq!(
        v.verify_relay(&token, "relay", NOW + 60 + 30).unwrap_err(),
        TokenError::Expired
    );
    let connect_only = mint(vec![Scope::Connect], "relay");
    assert_eq!(
        v.verify_relay(&connect_only, "relay", NOW).unwrap_err(),
        TokenError::MissingScope
    );
    let mut forged = token.clone();
    let last = forged.len() - 1;
    forged[last] ^= 1;
    assert!(v.verify_relay(&forged, "relay", NOW).is_err());
    let mut tampered = token;
    tampered[40] ^= 1;
    assert!(v.verify_relay(&tampered, "relay", NOW).is_err());
    // An unknown party byte is malformed, not silently A.
    let mut bytes = vec![3];
    bytes.extend_from_slice(&1u64.to_be_bytes());
    bytes.extend_from_slice(&[0; 16]);
    bytes.push(2);
    assert!(matches!(
        Scope::decode(&mut Reader(&bytes)),
        Err(TokenError::Malformed("relay party"))
    ));
}

#[test]
fn key_rotation_overlaps_and_revocation_is_immediate() {
    let old = issuer("2026-a");
    let new = issuer("2026-b");
    let cert = fingerprint(b"cert");
    let v = TokenVerifier::new(VerifierConfig::default(), [old.trusted_key()]).unwrap();
    let old_token = old.issue(&request(cert), NOW).unwrap();
    let new_token = new.issue(&request(cert), NOW).unwrap();
    let e = expect(&Scope::Connect, &cert, false);
    assert!(v.verify(&old_token, &e, NOW).is_ok());
    assert_eq!(v.verify(&new_token, &e, NOW), Err(TokenError::UnknownKey));
    v.add_key(new.trusted_key()).unwrap();
    assert!(v.verify(&old_token, &e, NOW).is_ok());
    assert!(v.verify(&new_token, &e, NOW).is_ok());
    assert!(v.remove_key("2026-a").unwrap());
    assert_eq!(v.verify(&old_token, &e, NOW), Err(TokenError::UnknownKey));
    assert_eq!(v.key_ids(), vec!["2026-b".to_owned()]);
}

#[test]
fn invalid_requests_never_produce_tokens() {
    let signer = issuer("k1");
    let cert = fingerprint(b"c");
    let bad = |mutate: fn(&mut TokenRequest<'static>)| {
        let mut r = request(cert);
        mutate(&mut r);
        signer.issue(&r, NOW).is_err()
    };
    assert!(bad(|r| r.audience = ""));
    assert!(bad(|r| r.audience = "has space"));
    assert!(bad(|r| r.subject = ""));
    assert!(bad(|r| r.subject = "line\nbreak"));
    assert!(bad(|r| r.scopes = vec![]));
    assert!(bad(|r| r.scopes = vec![Scope::Connect, Scope::Connect]));
    assert!(bad(|r| r.scopes = vec![Scope::Custom("bad scope".into())]));
    assert!(bad(|r| r.lifetime_secs = 0));
    assert!(
        TokenIssuer::from_pkcs8("k", "i", b"not a key", 10).is_err(),
        "garbage key material"
    );
    assert!(
        TokenIssuer::from_pkcs8("bad id", "i", &TokenIssuer::generate_pkcs8().unwrap(), 10)
            .is_err()
    );
}

#[test]
fn openssl_style_pkcs8_v1_keys_load() {
    // PKCS#8 v1 Ed25519 wrapper (as written by `openssl genpkey -algorithm ed25519`).
    let mut der = vec![
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    der.extend_from_slice(&[7u8; 32]);
    let signer = TokenIssuer::from_pkcs8("k1", "iss", &der, 600).unwrap();
    let cert = fingerprint(b"c");
    let token = signer.issue(&request(cert), NOW).unwrap();
    let v = TokenVerifier::new(VerifierConfig::default(), [signer.trusted_key()]).unwrap();
    assert!(
        v.verify(&token, &expect(&Scope::Connect, &cert, false), NOW)
            .is_ok()
    );
}

#[test]
fn truncated_scope_and_garbage_inputs_do_not_panic() {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let signer = issuer("k1");
    let cert = fingerprint(b"cert");
    let v = verifier(&signer);
    let e = expect(&Scope::Connect, &cert, true);
    for _ in 0..2000 {
        let len = (next() % 1200) as usize;
        let junk: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        assert!(v.verify(&junk, &e, NOW).is_err());
    }
    assert_eq!(v.replay_entries(), 0);
}
