//! The signing authority and the public keys it hands to verifiers.
use super::{
    CertFingerprint, Claims, MAX_KEY_ID_BYTES, MAX_NAME_BYTES, MAX_TOKEN_BYTES, NONCE_BYTES, Scope,
    TokenError, claims::signing_input,
};
use crate::text::valid_ident;
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{Ed25519KeyPair, KeyPair},
};
use zeroize::Zeroizing;

/// What a token is minted for.
#[derive(Clone, Debug)]
pub struct TokenRequest<'a> {
    /// The service the token is for.
    pub audience: &'a str,
    /// The player the token speaks for.
    pub subject: &'a str,
    /// Session the token belongs to, if any.
    pub session: Option<u64>,
    /// Fingerprint of the certificate the holder will present on the TLS connection.
    pub cert_sha256: CertFingerprint,
    /// Seconds from issue to expiry.
    pub lifetime_secs: u64,
    /// What the token permits.
    pub scopes: Vec<Scope>,
}

/// Signing authority. Holds the private key: no `Debug`, `Clone` or `Serialize`.
pub struct TokenIssuer {
    key_id: String,
    issuer: String,
    pair: Ed25519KeyPair,
    rng: SystemRandom,
    max_lifetime_secs: u64,
}
impl TokenIssuer {
    /// Loads an Ed25519 PKCS#8 key (ring-generated v2 or OpenSSL v1).
    ///
    /// # Errors
    ///
    /// [`TokenError::InvalidRequest`] for an invalid key id or issuer, a zero maximum
    /// lifetime or bytes that are not an Ed25519 PKCS#8 key.
    pub fn from_pkcs8(
        key_id: impl Into<String>,
        issuer: impl Into<String>,
        pkcs8: &[u8],
        max_lifetime_secs: u64,
    ) -> Result<Self, TokenError> {
        let key_id = key_id.into();
        let issuer = issuer.into();
        if !valid_ident(&key_id, MAX_KEY_ID_BYTES) || !valid_ident(&issuer, MAX_NAME_BYTES) {
            return Err(TokenError::InvalidRequest("key id or issuer"));
        }
        if max_lifetime_secs == 0 {
            return Err(TokenError::InvalidRequest("max lifetime"));
        }
        let pair = Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8)
            .map_err(|_| TokenError::InvalidRequest("signing key"))?;
        Ok(Self {
            key_id,
            issuer,
            pair,
            rng: SystemRandom::new(),
            max_lifetime_secs,
        })
    }
    /// Generates a fresh signing key as PKCS#8 DER. The caller must protect the returned bytes.
    ///
    /// # Errors
    ///
    /// [`TokenError::Internal`] if the system random generator fails.
    pub fn generate_pkcs8() -> Result<Zeroizing<Vec<u8>>, TokenError> {
        Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map(|document| Zeroizing::new(document.as_ref().to_vec()))
            .map_err(|_| TokenError::Internal)
    }
    /// Identifier of the signing key.
    pub fn key_id(&self) -> &str {
        &self.key_id
    }
    /// Issuer name written into every token.
    pub fn issuer(&self) -> &str {
        &self.issuer
    }
    /// Longest lifetime this issuer will sign.
    pub fn max_lifetime_secs(&self) -> u64 {
        self.max_lifetime_secs
    }
    /// The public half, for verifiers (game servers, relays).
    pub fn trusted_key(&self) -> TrustedKey {
        let mut public_key = [0; 32];
        public_key.copy_from_slice(self.pair.public_key().as_ref());
        TrustedKey {
            key_id: self.key_id.clone(),
            issuer: self.issuer.clone(),
            public_key,
        }
    }
    /// Mints and signs one token. `now_unix` is seconds since the Unix epoch.
    ///
    /// # Errors
    ///
    /// [`TokenError::InvalidRequest`] for a lifetime that is zero, above the maximum or past
    /// the end of `u64` time, or an invalid audience, subject, scope count, duplicate scope or
    /// custom scope. [`TokenError::Internal`] if the random generator fails.
    pub fn issue(&self, request: &TokenRequest<'_>, now_unix: u64) -> Result<Vec<u8>, TokenError> {
        if request.lifetime_secs == 0 || request.lifetime_secs > self.max_lifetime_secs {
            return Err(TokenError::InvalidRequest("lifetime"));
        }
        let expires_at = now_unix
            .checked_add(request.lifetime_secs)
            .ok_or(TokenError::InvalidRequest("lifetime"))?;
        let mut nonce = [0; NONCE_BYTES];
        self.rng
            .fill(&mut nonce)
            .map_err(|_| TokenError::Internal)?;
        let claims = Claims {
            key_id: self.key_id.clone(),
            issuer: self.issuer.clone(),
            audience: request.audience.to_owned(),
            subject: request.subject.to_owned(),
            session: request.session,
            cert_sha256: request.cert_sha256,
            issued_at: now_unix,
            expires_at,
            nonce,
            scopes: request.scopes.clone(),
        };
        let mut token = claims.encode_payload()?;
        let signature = self.pair.sign(&signing_input(&token));
        token.extend_from_slice(signature.as_ref());
        debug_assert!(token.len() <= MAX_TOKEN_BYTES);
        Ok(token)
    }
}

/// A public verification key and the issuer name it may assert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedKey {
    pub(super) key_id: String,
    pub(super) issuer: String,
    pub(super) public_key: [u8; 32],
}
impl TrustedKey {
    /// A key to trust, from its public half.
    ///
    /// # Errors
    ///
    /// [`TokenError::InvalidRequest`] for an invalid key id or issuer.
    pub fn new(
        key_id: impl Into<String>,
        issuer: impl Into<String>,
        public_key: [u8; 32],
    ) -> Result<Self, TokenError> {
        let key_id = key_id.into();
        let issuer = issuer.into();
        if !valid_ident(&key_id, MAX_KEY_ID_BYTES) || !valid_ident(&issuer, MAX_NAME_BYTES) {
            return Err(TokenError::InvalidRequest("key id or issuer"));
        }
        Ok(Self {
            key_id,
            issuer,
            public_key,
        })
    }
    /// Identifier of the key.
    pub fn key_id(&self) -> &str {
        &self.key_id
    }
    /// The raw Ed25519 public key.
    pub fn public_key(&self) -> &[u8; 32] {
        &self.public_key
    }
}
