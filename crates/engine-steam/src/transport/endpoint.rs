//! The public server and client endpoints over the shared transport core.

use std::net::SocketAddr;
use std::time::Instant;

use engine_network::{
    Delivery, Error, Lane, LinkEvent, LinkStats, MessageEndpoint, PeerId, PollBudget, Result,
    SERVER_PEER, TransportKind, TransportSecurity,
};

use super::{
    AuthPolicy, Core, Dial, Role, State, SteamClientConfig, SteamListen, SteamServerConfig, Target,
    steam_error,
};
use crate::net::RelayStatus;
use crate::session::{NetKey, SteamSession};
use crate::types::SteamId;

/// Server side of the Steam transport.
#[must_use]
pub struct SteamServerEndpoint {
    core: Core,
}

impl SteamServerEndpoint {
    /// Starts listening. A P2P listener also starts the asynchronous relay initialisation;
    /// clients cannot reach it until [`Self::relay_status`] is `Ready`.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for `IdentityOnly` with an IP listener or a zero `max_peers` or
    /// `max_pending_requests`; [`Error::Io`] when Steam cannot listen; [`Error::Io`] when Steam
    /// is not ready or cannot report its message limit; [`Error::Invalid`] when that limit is
    /// too small for a frame.
    pub fn listen(session: SteamSession, config: SteamServerConfig) -> Result<Self> {
        if config.auth == AuthPolicy::IdentityOnly && matches!(config.listen, SteamListen::Ip(_)) {
            return Err(Error::Invalid("IdentityOnly requires a P2P listener"));
        }
        if config.limits.max_peers == 0 || config.limits.max_pending_requests == 0 {
            return Err(Error::Invalid("limits must be positive"));
        }
        let listen = session
            .with_backend(|b| match config.listen {
                SteamListen::P2p { virtual_port } => {
                    let _ = b.net_init_relay();
                    b.net_listen_p2p(virtual_port)
                }
                SteamListen::Ip(addr) => b.net_listen_ip(addr),
            })
            .map_err(steam_error)?;
        let role = Role::Server {
            listen,
            auth: config.auth,
        };
        match Core::new(session.clone(), role, config.limits) {
            Ok(core) => {
                session.net_claim(core.owner, NetKey::Listen(listen));
                Ok(Self { core })
            }
            Err(error) => {
                session.with_backend(|b| {
                    let _ = b.net_close_listen(listen);
                });
                Err(error)
            }
        }
    }

    /// State of the relay network P2P clients need.
    pub fn relay_status(&self) -> RelayStatus {
        self.core.relay_status()
    }

    /// This server's SteamID.
    pub fn local_steam_id(&self) -> SteamId {
        self.core.me
    }

    /// The SteamID of an admitted peer (valid once `Authenticated` was delivered).
    pub fn peer_steam_id(&self, peer: PeerId) -> Option<SteamId> {
        self.core.admitted(peer).and_then(|p| p.steam_id)
    }

    /// Peers that connected but are not yet admitted.
    pub fn pending_peers(&self) -> usize {
        self.core
            .peers
            .values()
            .filter(|p| p.state != State::Admitted)
            .count()
    }
}

/// Client side of the Steam transport.
#[must_use]
pub struct SteamClientEndpoint {
    core: Core,
}

impl SteamClientEndpoint {
    /// Dials a hosting player by SteamID through the relay network. The dial is deferred
    /// until the relay is `Ready`; failure or timeout is reported as `Disconnected`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when Steam is not ready or cannot report its message limit;
    /// [`Error::Invalid`] when that limit is too small for a frame. A failed dial is reported
    /// by `poll` as `Disconnected`, not here.
    pub fn connect_p2p(
        session: SteamSession,
        host: SteamId,
        virtual_port: i32,
        mut config: SteamClientConfig,
    ) -> Result<Self> {
        config.expected_server = Some(host);
        let _ = session.with_backend(|b| b.net_init_relay());
        Self::start(session, Target::P2p { host, virtual_port }, config)
    }

    /// Dials a UDP address. The server is unauthenticated unless
    /// `config.expected_server` is set (and even then only a claim is compared).
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when Steam is not ready or cannot report its message limit;
    /// [`Error::Invalid`] when that limit is too small for a frame. A failed dial is reported
    /// by `poll` as `Disconnected`, not here.
    pub fn connect_ip(
        session: SteamSession,
        addr: SocketAddr,
        config: SteamClientConfig,
    ) -> Result<Self> {
        Self::start(session, Target::Ip(addr), config)
    }

    fn start(session: SteamSession, target: Target, config: SteamClientConfig) -> Result<Self> {
        let role = Role::Client {
            dial: Some(Dial {
                target,
                started: Instant::now(),
            }),
            expected: config.expected_server,
            ticket: None,
        };
        let mut core = Core::new(session, role, config.limits)?;
        core.advance_dial();
        Ok(Self { core })
    }

    /// State of the relay network.
    pub fn relay_status(&self) -> RelayStatus {
        self.core.relay_status()
    }

    /// This client's SteamID.
    pub fn local_steam_id(&self) -> SteamId {
        self.core.me
    }

    /// The server's SteamID once admitted.
    pub fn server_steam_id(&self) -> Option<SteamId> {
        self.core.admitted(SERVER_PEER).and_then(|p| p.steam_id)
    }

    /// True while the dial is waiting for the relay network.
    pub fn waiting_for_relay(&self) -> bool {
        matches!(&self.core.role, Role::Client { dial: Some(_), .. })
    }
}

macro_rules! endpoint_impl {
    ($ty:ty) => {
        impl MessageEndpoint for $ty {
            fn transport(&self) -> TransportKind {
                TransportKind::Steam
            }
            fn security(&self) -> TransportSecurity {
                TransportSecurity::PlatformEncrypted
            }
            fn connected_peers(&self) -> Vec<PeerId> {
                self.core
                    .peers
                    .iter()
                    .filter(|(_, p)| p.state == State::Admitted)
                    .map(|(id, _)| *id)
                    .collect()
            }
            fn max_payload(&self, peer: PeerId, delivery: Delivery) -> Option<usize> {
                self.core
                    .admitted(peer)
                    .map(|_| self.core.max_payload(delivery))
            }
            fn send(
                &mut self,
                peer: PeerId,
                lane: Lane,
                delivery: Delivery,
                payload: &[u8],
            ) -> Result<()> {
                self.core.send(peer, lane, delivery, payload)
            }
            fn poll(&mut self, budget: PollBudget) -> Result<Vec<LinkEvent>> {
                self.core.poll(budget)
            }
            fn stats(&self, peer: PeerId) -> Option<LinkStats> {
                self.core.stats(peer)
            }
            fn disconnect(&mut self, peer: PeerId) -> bool {
                self.core.disconnect(peer)
            }
        }
    };
}

endpoint_impl!(SteamServerEndpoint);
endpoint_impl!(SteamClientEndpoint);
