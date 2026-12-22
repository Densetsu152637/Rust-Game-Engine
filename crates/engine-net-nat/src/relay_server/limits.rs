//! Trusted limits of a [`RelayServer`](super::RelayServer).
use crate::{Error, Result, wire};
use serde::{Deserialize, Serialize};

/// Trusted server limits, validated by [`RelayServer::new`](super::RelayServer::new).
/// JSON field names match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RelayLimits {
    /// Live allocations (two per channel); 0 disables relaying (discovery only).
    pub max_allocations: usize,
    /// Lifetime granted per allocate/refresh; clients refresh before it ends.
    pub allocation_lifetime_secs: u32,
    /// Forwarded payload bytes per second per allocation (one-second burst).
    pub allocation_bytes_per_second: u64,
    /// Forwarded packets per second per allocation.
    pub allocation_packets_per_second: u32,
    /// Forwarded bytes and packets per second across all allocations.
    pub global_bytes_per_second: u64,
    /// Forwarded packets per second across all allocations.
    pub global_packets_per_second: u32,
    /// Control requests per second per source. IPv4 sources are keyed by address and IPv6
    /// sources by /64. The rate applies separately to unauthenticated binding requests,
    /// unauthenticated allocate challenges, verified (cookie-bearing) allocates per source
    /// address and port, and refreshes per allocation. Spoofed traffic can only drain the
    /// unauthenticated buckets of the address it forges.
    pub control_requests_per_second_per_ip: u32,
    /// Burst of the per-source control limit.
    pub control_burst_per_ip: u32,
    /// Sources tracked by each control limiter table; new sources are refused when full of
    /// active ones.
    pub max_tracked_ips: usize,
    /// Credential checks ([`Authorizer`](super::Authorizer) calls)
    /// per second across all sources, and the burst.
    /// Only requests that proved return routability and passed their own source bucket can
    /// consume it.
    pub global_authorizations_per_second: u32,
    /// Burst of the global credential-check limit.
    pub global_authorization_burst: u32,
    /// Largest relayed payload (QUIC datagram) in bytes.
    pub max_payload_bytes: usize,
    /// Longest credential passed to the [`Authorizer`](super::Authorizer).
    pub max_credential_bytes: usize,
    /// Validity window of return-routability cookies (accepted for one to two windows).
    pub cookie_lifetime_secs: u32,
}
impl Default for RelayLimits {
    fn default() -> Self {
        Self {
            max_allocations: 1024,
            allocation_lifetime_secs: 120,
            allocation_bytes_per_second: 1024 * 1024,
            allocation_packets_per_second: 2000,
            global_bytes_per_second: 64 * 1024 * 1024,
            global_packets_per_second: 100_000,
            control_requests_per_second_per_ip: 20,
            control_burst_per_ip: 40,
            max_tracked_ips: 4096,
            global_authorizations_per_second: 200,
            global_authorization_burst: 400,
            max_payload_bytes: 1472,
            max_credential_bytes: 512,
            cookie_lifetime_secs: 10,
        }
    }
}
impl RelayLimits {
    /// Checks every bound.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] when a value is out of range or the rates are inconsistent.
    pub fn validate(&self) -> Result<()> {
        if self.max_allocations > 16_384
            || !(1..=3600).contains(&self.allocation_lifetime_secs)
            || self.allocation_bytes_per_second < self.max_payload_bytes as u64
            || self.allocation_packets_per_second == 0
            || self.global_bytes_per_second < self.allocation_bytes_per_second
            || self.global_packets_per_second < self.allocation_packets_per_second
            || self.control_requests_per_second_per_ip == 0
            || self.control_burst_per_ip == 0
            || !(1..=1_000_000).contains(&self.max_tracked_ips)
            || self.global_authorizations_per_second == 0
            || self.global_authorization_burst == 0
            || !(1200..=65_000).contains(&self.max_payload_bytes)
            || !(1..=wire::MAX_CREDENTIAL_BYTES).contains(&self.max_credential_bytes)
            || !(1..=300).contains(&self.cookie_lifetime_secs)
        {
            return Err(Error::Invalid("invalid relay limits"));
        }
        Ok(())
    }
}
