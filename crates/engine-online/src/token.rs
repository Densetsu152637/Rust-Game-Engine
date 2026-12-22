//! Ed25519-signed, certificate-bound bearer tokens in a bounded canonical binary encoding.
//!
//! ```text
//! u8  version (1)
//! u8  len | key id      (1..=32,  ASCII identifier)
//! u8  len | issuer      (1..=64,  ASCII identifier)
//! u8  len | audience    (1..=64,  ASCII identifier)
//! u8  len | subject     (1..=64,  UTF-8 without control characters)
//! u8  has_session (0|1) | [u64 BE session id]
//! [32] SHA-256 of the client's TLS leaf certificate DER
//! u64 BE issued_at (unix seconds) | u64 BE expires_at | [16] random nonce
//! u8  scope count (1..=8) | scopes
//!       1 Connect | 2 JoinSession u64 session, u64 epoch
//!       3 Relay u64 session, [16] channel, u8 party (0 A | 1 B) | 4 Custom u8 len (1..=32) id
//! [64] Ed25519 signature over "engine-online/token/v1\0" || everything above
//! ```
//!
//! Every field is validated while parsing, trailing bytes are rejected and the encoding is
//! deterministic, so a token has exactly one valid byte representation. Parsing happens before
//! signature verification but allocates only bounded, validated strings. A token proves what the
//! issuer asserted; it is only useful to the holder of the certificate named in it, because every
//! verifier also compares that fingerprint with the certificate of the live TLS connection.
mod claims;
mod issuer;
mod replay;
#[cfg(test)]
mod tests;
mod verifier;

pub use claims::{Claims, RelayParty, Scope};
pub use issuer::{TokenIssuer, TokenRequest, TrustedKey};
pub use verifier::{Expect, RelayClaims, TokenVerifier, VerifiedToken, VerifierConfig};

#[cfg(test)]
use claims::{Reader, parse};
use ring::digest;
use std::fmt;

pub const TOKEN_VERSION: u8 = 1;
pub const MAX_TOKEN_BYTES: usize = 1024;
pub const SIGNATURE_BYTES: usize = 64;
pub const NONCE_BYTES: usize = 16;
pub const MAX_KEY_ID_BYTES: usize = 32;
pub const MAX_NAME_BYTES: usize = 64;
pub const MAX_SCOPES: usize = 8;
pub const MAX_CUSTOM_SCOPE_BYTES: usize = 32;
/// Most public keys a verifier trusts at once (rotation overlap needs only a few).
pub const MAX_TRUSTED_KEYS: usize = 16;
const DOMAIN: &[u8] = b"engine-online/token/v1\0";

/// SHA-256 of a DER-encoded TLS leaf certificate.
pub type CertFingerprint = [u8; 32];

/// Computes the fingerprint tokens are bound to.
pub fn fingerprint(certificate_der: &[u8]) -> CertFingerprint {
    let mut out = [0; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, certificate_der).as_ref());
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenError {
    Malformed(&'static str),
    UnsupportedVersion,
    UnknownKey,
    BadSignature,
    WrongIssuer,
    WrongAudience,
    NotYetValid,
    Expired,
    LifetimeTooLong,
    MissingScope,
    WrongCertificate,
    Replayed,
    ReplayCacheFull,
    InvalidRequest(&'static str),
    Internal,
}
impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(why) => write!(f, "malformed token: {why}"),
            Self::UnsupportedVersion => f.write_str("unsupported token version"),
            Self::UnknownKey => f.write_str("unknown token key"),
            Self::BadSignature => f.write_str("bad token signature"),
            Self::WrongIssuer => f.write_str("wrong token issuer"),
            Self::WrongAudience => f.write_str("wrong token audience"),
            Self::NotYetValid => f.write_str("token not yet valid"),
            Self::Expired => f.write_str("token expired"),
            Self::LifetimeTooLong => f.write_str("token lifetime too long"),
            Self::MissingScope => f.write_str("token lacks the required scope"),
            Self::WrongCertificate => f.write_str("token bound to another certificate"),
            Self::Replayed => f.write_str("token already used"),
            Self::ReplayCacheFull => f.write_str("token replay cache is full"),
            Self::InvalidRequest(why) => write!(f, "invalid token request: {why}"),
            Self::Internal => f.write_str("token subsystem failure"),
        }
    }
}
impl std::error::Error for TokenError {}
