//! Self-hostable online services for the engine: certificate-bound authentication tokens,
//! a lobby / session browser, rule-based matchmaking and host migration, carried on
//! `Lane::SESSION` of any [`engine_network::MessageEndpoint`].
//!
//! Layering (see `docs/online-services.md`):
//! - sans-IO cores: [`token`], [`gate`], [`lobby`], [`matchmaking`], [`migration`] and the
//!   combined [`service::OnlineService`] take explicit time and return data;
//! - [`relay`] derives pair-scoped relay credentials and adapts them to an `engine-net-nat`
//!   relay; [`pin`] pins a session host's game-server certificate;
//! - thin drivers: [`server::OnlineServer`] and [`client::OnlineClient`] pump an endpoint;
//! - the reference server `engine-online-server` and its JSON [`config`].
//!
//! Nothing here opens a socket except the reference server binary, and no third-party hosted
//! service is involved.
//!
//! # Example
//!
//! Admit one peer with a certificate-bound connect token, without any I/O:
//!
//! ```
//! use engine_online::{
//!     Action, ClientBody, ClientEnvelope, Now, OnlineService, Scope, ServiceConfig, TokenIssuer,
//!     TokenVerifier, VerifierConfig, fingerprint,
//!     protocol::{Blob, PROTOCOL_VERSION},
//!     token::TokenRequest,
//! };
//! use std::sync::Arc;
//!
//! let key = TokenIssuer::generate_pkcs8()?;
//! let issuer = TokenIssuer::from_pkcs8("k1", "studio", &key, 3600)?;
//! let verifier = Arc::new(TokenVerifier::new(
//!     VerifierConfig::default(),
//!     [issuer.trusted_key()],
//! )?);
//! let certificate = fingerprint(b"DER of the client's TLS leaf certificate");
//! let now = Now {
//!     mono_ms: 0,
//!     unix_secs: 1_800_000_000,
//! };
//! let token = issuer.issue(
//!     &TokenRequest {
//!         audience: "engine-online",
//!         subject: "alice",
//!         session: None,
//!         cert_sha256: certificate,
//!         lifetime_secs: 60,
//!         scopes: vec![Scope::Connect],
//!     },
//!     now.unix_secs,
//! )?;
//!
//! let config = ServiceConfig::default();
//! let limits = config.limits.clone();
//! let mut service = OnlineService::new(config, issuer, verifier)?;
//! service.on_connected(1, Some(certificate), now);
//! let hello = ClientEnvelope {
//!     v: PROTOCOL_VERSION,
//!     id: 1,
//!     body: ClientBody::Hello { token: Blob(token) },
//! };
//! service.on_message(1, &hello.encode(&limits)?, now);
//! assert_eq!(service.subject_of(1), Some("alice"));
//! assert!(matches!(
//!     service.drain_actions().first(),
//!     Some(Action::Send { peer: 1, .. })
//! ));
//! # Ok::<(), engine_online::OnlineError>(())
//! ```
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
pub mod binding;
pub mod client;
pub mod config;
pub mod gate;
mod limiter;
pub mod limits;
pub mod lobby;
pub mod matchmaking;
pub mod migration;
pub mod pem;
pub mod pin;
pub mod protocol;
pub mod relay;
pub mod server;
pub mod service;
mod text;
pub mod token;

pub use binding::CertificateBinding;
pub use client::{ClientEvent, OnlineClient};
pub use gate::{GateConfig, GateError, Identity, Now, SessionGate};
pub use limits::OnlineLimits;
pub use lobby::{Lobby, LobbyError, PairIntro};
pub use matchmaking::{Matchmaker, ModeRules};
pub use migration::{InMemoryMigrationState, MigrationState, elect_host};
pub use protocol::{ClientBody, ClientEnvelope, ServerBody, ServerEnvelope};
pub use server::OnlineServer;
pub use service::{
    Action, InMemoryDirectory, OnlineService, PlayerDirectory, ServiceConfig, ServiceStats,
};
pub use token::{
    CertFingerprint, Claims, RelayClaims, RelayParty, Scope, TokenError, TokenIssuer,
    TokenVerifier, TrustedKey, VerifierConfig, fingerprint,
};

use std::fmt;

/// Crate error. Messages never contain keys, tokens or file contents.
#[derive(Debug)]
#[non_exhaustive]
pub enum OnlineError {
    /// A value or setting was refused; the text says which.
    Invalid(&'static str),
    /// The server configuration or a file it names could not be used.
    Config(String),
    /// A token operation failed.
    Token(TokenError),
    /// The transport failed.
    Network(engine_network::Error),
    /// A control message could not be encoded or decoded.
    Protocol(protocol::ProtocolError),
    /// Writing a file failed.
    Io(std::io::Error),
}
impl fmt::Display for OnlineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(why) => write!(f, "invalid: {why}"),
            Self::Config(why) => write!(f, "configuration: {why}"),
            Self::Token(e) => write!(f, "token: {e}"),
            Self::Network(e) => write!(f, "{e}"),
            Self::Protocol(e) => write!(f, "protocol: {e}"),
            Self::Io(e) => write!(f, "I/O: {e}"),
        }
    }
}
impl std::error::Error for OnlineError {}
impl From<TokenError> for OnlineError {
    fn from(value: TokenError) -> Self {
        Self::Token(value)
    }
}
impl From<engine_network::Error> for OnlineError {
    fn from(value: engine_network::Error) -> Self {
        Self::Network(value)
    }
}
impl From<protocol::ProtocolError> for OnlineError {
    fn from(value: protocol::ProtocolError) -> Self {
        Self::Protocol(value)
    }
}
impl From<std::io::Error> for OnlineError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
