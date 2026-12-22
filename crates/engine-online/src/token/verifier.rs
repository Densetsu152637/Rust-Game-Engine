//! Token verification against a rotating set of public keys.
use super::{
    CertFingerprint, Claims, MAX_TRUSTED_KEYS, RelayParty, Scope, TokenError, TrustedKey,
    claims::{parse, signing_input},
    fingerprint,
    replay::ReplayCache,
};
use ring::signature::{self, UnparsedPublicKey};
use std::{
    collections::BTreeMap,
    sync::{Mutex, RwLock},
};
use subtle::ConstantTimeEq;

/// Verifier limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifierConfig {
    /// Longest `expires_at - issued_at` accepted, regardless of what the issuer would sign.
    pub max_lifetime_secs: u64,
    /// Tolerated clock difference with the issuer, applied to both ends of the validity window.
    pub clock_skew_secs: u64,
    /// Most single-use nonces remembered; a full cache rejects single-use tokens (fail closed).
    pub replay_capacity: usize,
    /// Most live nonces remembered per certificate fingerprint. A fingerprint over its share
    /// evicts its own oldest nonce instead of taking space from others, so one certificate can
    /// never fill the cache and lock every other certificate out. The effective share is
    /// clamped to half of `replay_capacity` so at least two fingerprints always coexist.
    pub replay_per_fingerprint: usize,
}
impl Default for VerifierConfig {
    fn default() -> Self {
        Self {
            max_lifetime_secs: 24 * 3600,
            clock_skew_secs: 30,
            replay_capacity: 65_536,
            replay_per_fingerprint: 1024,
        }
    }
}

/// What a verifier requires of one token.
#[derive(Clone, Copy, Debug)]
pub struct Expect<'a> {
    pub audience: &'a str,
    /// Exact scope the token must carry.
    pub scope: &'a Scope,
    /// Fingerprint of the certificate of the live TLS connection presenting the token.
    pub cert_sha256: &'a CertFingerprint,
    /// Consume the nonce: a second presentation is rejected as a replay.
    pub single_use: bool,
}

/// Claims of a token that passed every check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedToken {
    pub claims: Claims,
}

/// What a verified relay credential allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayClaims {
    /// The member the credential was minted for.
    pub subject: String,
    pub session: u64,
    pub channel: [u8; 16],
    pub party: RelayParty,
    /// Unix seconds; the allocation must end by then.
    pub expires_at: u64,
}

/// Verifies tokens against a rotating set of public keys. Share it between threads with `Arc`.
pub struct TokenVerifier {
    config: VerifierConfig,
    keys: RwLock<BTreeMap<String, TrustedKey>>,
    replay: Mutex<ReplayCache>,
}
impl TokenVerifier {
    pub fn new(
        config: VerifierConfig,
        keys: impl IntoIterator<Item = TrustedKey>,
    ) -> Result<Self, TokenError> {
        if config.max_lifetime_secs == 0
            || config.replay_capacity == 0
            || config.replay_per_fingerprint == 0
        {
            return Err(TokenError::InvalidRequest("verifier config"));
        }
        let verifier = Self {
            config,
            keys: RwLock::default(),
            replay: Mutex::default(),
        };
        for key in keys {
            verifier.add_key(key)?;
        }
        Ok(verifier)
    }
    /// Starts trusting a key (rotation: add the new key, switch the signer, later remove the old).
    pub fn add_key(&self, key: TrustedKey) -> Result<(), TokenError> {
        let mut keys = self.keys.write().map_err(|_| TokenError::Internal)?;
        if !keys.contains_key(&key.key_id) && keys.len() >= MAX_TRUSTED_KEYS {
            return Err(TokenError::InvalidRequest("too many trusted keys"));
        }
        keys.insert(key.key_id.clone(), key);
        Ok(())
    }
    /// Stops trusting a key immediately; its outstanding tokens stop verifying.
    pub fn remove_key(&self, key_id: &str) -> Result<bool, TokenError> {
        Ok(self
            .keys
            .write()
            .map_err(|_| TokenError::Internal)?
            .remove(key_id)
            .is_some())
    }
    pub fn key_ids(&self) -> Vec<String> {
        self.keys
            .read()
            .map(|keys| keys.keys().cloned().collect())
            .unwrap_or_default()
    }
    /// Encoding, key, signature, issuer, audience, validity window and lifetime: everything
    /// that does not depend on what the token is used for.
    fn verify_signed(
        &self,
        token: &[u8],
        audience: &str,
        now_unix: u64,
    ) -> Result<Claims, TokenError> {
        let (claims, payload, signature) = parse(token)?;
        let key = self
            .keys
            .read()
            .map_err(|_| TokenError::Internal)?
            .get(&claims.key_id)
            .cloned()
            .ok_or(TokenError::UnknownKey)?;
        UnparsedPublicKey::new(&signature::ED25519, &key.public_key)
            .verify(&signing_input(payload), signature)
            .map_err(|_| TokenError::BadSignature)?;
        if claims.issuer != key.issuer {
            return Err(TokenError::WrongIssuer);
        }
        if claims.audience != audience {
            return Err(TokenError::WrongAudience);
        }
        let skew = self.config.clock_skew_secs;
        if claims.issued_at > now_unix.saturating_add(skew) {
            return Err(TokenError::NotYetValid);
        }
        if claims.expires_at.saturating_add(skew) <= now_unix {
            return Err(TokenError::Expired);
        }
        if claims.expires_at - claims.issued_at > self.config.max_lifetime_secs {
            return Err(TokenError::LifetimeTooLong);
        }
        Ok(claims)
    }
    /// Checks, in order: encoding, key, signature, issuer, audience, validity window and
    /// lifetime, scope, certificate binding (constant time) and finally replay. The nonce is
    /// consumed only when every other check passed.
    pub fn verify(
        &self,
        token: &[u8],
        expect: &Expect<'_>,
        now_unix: u64,
    ) -> Result<VerifiedToken, TokenError> {
        let claims = self.verify_signed(token, expect.audience, now_unix)?;
        if !claims.scopes.iter().any(|scope| scope == expect.scope) {
            return Err(TokenError::MissingScope);
        }
        if !bool::from(
            claims
                .cert_sha256
                .as_slice()
                .ct_eq(expect.cert_sha256.as_slice()),
        ) {
            return Err(TokenError::WrongCertificate);
        }
        if expect.single_use {
            let skew = self.config.clock_skew_secs;
            let retain_until = claims.expires_at.saturating_add(skew);
            self.replay
                .lock()
                .map_err(|_| TokenError::Internal)?
                .insert(
                    claims.nonce,
                    claims.cert_sha256,
                    retain_until,
                    now_unix,
                    (
                        self.config.replay_capacity,
                        self.config.replay_per_fingerprint,
                    ),
                )?;
        }
        Ok(VerifiedToken { claims })
    }
    /// Verifies a relay credential for `audience`: signature, issuer, audience, validity and the
    /// `Relay` scope. A relay sees no TLS certificate of the holder, so unlike
    /// [`verify`](Self::verify) this checks **no certificate binding and consumes no nonce**
    /// (allocate requests are retransmitted). The credential is a bearer secret bounded by its
    /// expiry and by the relay's return-routability cookie; see `docs/online-nat-relay.md`.
    pub fn verify_relay(
        &self,
        token: &[u8],
        audience: &str,
        now_unix: u64,
    ) -> Result<RelayClaims, TokenError> {
        let claims = self.verify_signed(token, audience, now_unix)?;
        let (session, channel, party) = claims
            .scopes
            .iter()
            .find_map(|scope| match scope {
                Scope::Relay {
                    session,
                    channel,
                    party,
                } => Some((*session, *channel, *party)),
                _ => None,
            })
            .ok_or(TokenError::MissingScope)?;
        Ok(RelayClaims {
            subject: claims.subject,
            session,
            channel,
            party,
            expires_at: claims.expires_at,
        })
    }
    /// Convenience for a game server admitting a joiner: the token must carry
    /// `JoinSession { session, epoch }` for this server's audience and be bound to the
    /// certificate the player presented. Join tokens are single use.
    pub fn verify_join(
        &self,
        token: &[u8],
        audience: &str,
        session: u64,
        epoch: u64,
        peer_certificate_der: &[u8],
        now_unix: u64,
    ) -> Result<VerifiedToken, TokenError> {
        let scope = Scope::JoinSession { session, epoch };
        self.verify(
            token,
            &Expect {
                audience,
                scope: &scope,
                cert_sha256: &fingerprint(peer_certificate_der),
                single_use: true,
            },
            now_unix,
        )
    }
    /// Entries currently held by the replay cache (for tests and telemetry).
    pub fn replay_entries(&self) -> usize {
        self.replay
            .lock()
            .map(|cache| cache.by_nonce.len())
            .unwrap_or(0)
    }
    /// Live replay entries of one certificate fingerprint (for tests and telemetry).
    pub fn replay_entries_for(&self, fingerprint: &CertFingerprint) -> usize {
        self.replay
            .lock()
            .map(|cache| cache.live_for(fingerprint))
            .unwrap_or(0)
    }
}
