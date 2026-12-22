//! Mutually authenticated QUIC endpoints for the engine's [`MessageEndpoint`] contract.
//!
//! Built on the sans-IO `quinn-proto` state machine with rustls (ring provider). Endpoints are
//! driven synchronously inside `poll` over a pluggable nonblocking [`DatagramSocket`]: no async
//! runtime, threads or sleeping. Delivery mapping: reliable-ordered payloads use one ordered
//! stream per lane, reliable-unordered payloads one short stream each, and unreliable(-sequenced)
//! payloads QUIC DATAGRAM frames. See `docs/networking-transport.md`.
//!
//! [`MessageEndpoint`]: engine_network::MessageEndpoint
//!
//! ```
//! use engine_net_quic::{
//!     QuicClient, QuicClientConfig, QuicClientSecurity, QuicServer, QuicServerConfig,
//!     QuicServerSecurity,
//! };
//! use engine_network::{CertificateDer, MessageEndpoint, PollBudget, PrivateKeyDer};
//! use rcgen::generate_simple_self_signed;
//! use std::{net::SocketAddr, thread, time::Duration};
//!
//! let identity = |name: &str| {
//!     let generated = generate_simple_self_signed(vec![name.into()])?;
//!     let key = PrivateKeyDer::Pkcs8(generated.signing_key.serialize_der().into());
//!     let cert: CertificateDer<'static> = generated.cert.der().clone();
//!     Ok::<_, rcgen::Error>((cert, key))
//! };
//! let (server_cert, server_key) = identity("localhost")?;
//! let (client_cert, client_key) = identity("player")?;
//! let allowed = client_cert.clone();
//! let mut server = QuicServer::bind(
//!     SocketAddr::from(([127, 0, 0, 1], 0)),
//!     QuicServerConfig::default(),
//!     QuicServerSecurity::new(
//!         vec![server_cert.clone()],
//!         server_key,
//!         [client_cert.clone()],
//!         move |_, chain| chain.first() == Some(&allowed),
//!     )?,
//! )?;
//! let mut client = QuicClient::connect(
//!     server.local_addr()?,
//!     QuicClientConfig::default(),
//!     QuicClientSecurity::new("localhost", [server_cert], vec![client_cert], client_key)?,
//! )?;
//! for _ in 0..5000 {
//!     server.poll(PollBudget::default())?;
//!     client.poll(PollBudget::default())?;
//!     if client.is_connected() {
//!         break;
//!     }
//!     thread::sleep(Duration::from_millis(1));
//! }
//! assert!(client.is_connected());
//! # Ok::<(), Box<dyn std::error::Error>>(())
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
mod client;
mod conditioned;
mod config;
mod link;
mod security;
mod server;
mod socket;

pub use client::QuicClient;
pub use conditioned::{
    ConditionStats, ConditionedSocket, DEFAULT_MAX_DELAYED_BYTES, DEFAULT_MAX_DELAYED_DATAGRAMS,
};
pub use config::{
    CongestionControl, MAX_MESSAGE_BYTES_LIMIT, QuicClientConfig, QuicLimits, QuicServerConfig,
};
pub use link::QUIC_PROTOCOL_VERSION;
pub use security::{QUIC_ALPN, QuicClientSecurity, QuicServerSecurity};
pub use server::QuicServer;
pub use socket::DatagramSocket;

#[cfg(test)]
mod tests;
