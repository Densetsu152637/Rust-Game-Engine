//! Field-level bounds of client messages.
use super::{
    Attributes, Blob, ClientBody, CreateSession, JoinTarget, MAX_CODE_BYTES, MAX_IDENT_BYTES,
    MAX_RATING, SessionFilter, TicketSpec,
};
use crate::{
    limits::OnlineLimits,
    text::{valid_attributes, valid_ident, valid_text},
    token::MAX_TOKEN_BYTES,
};

impl ClientBody {
    /// Field-level bounds. Called by [`ClientEnvelope::decode`](super::ClientEnvelope::decode);
    /// nothing is stored before it passes.
    ///
    /// # Errors
    ///
    /// The name of the first field out of bounds.
    pub fn validate(&self, limits: &OnlineLimits) -> Result<(), &'static str> {
        match self {
            Self::Hello { token } => {
                if token.0.is_empty() || token.0.len() > MAX_TOKEN_BYTES {
                    return Err("token size");
                }
            }
            Self::CreateSession(create) => validate_create(create, limits)?,
            Self::ListSessions {
                filter,
                after: _,
                limit,
            } => validate_list(filter, *limit, limits)?,
            Self::JoinSession { target, candidates } => {
                if let JoinTarget::Code { code } = target
                    && (code.is_empty() || code.len() > MAX_CODE_BYTES)
                {
                    return Err("join code");
                }
                if candidates
                    .as_ref()
                    .is_some_and(|b| !candidates_ok(b, limits))
                {
                    return Err("candidates size");
                }
            }
            Self::LeaveSession { .. }
            | Self::SetReady { .. }
            | Self::RequestJoinToken { .. }
            | Self::RotateCode { .. }
            | Self::CancelTicket { .. } => {}
            Self::RequestRelayToken { peer, .. } | Self::RequestPeerIntro { peer, .. } => {
                if !valid_text(peer, crate::token::MAX_NAME_BYTES) {
                    return Err("peer");
                }
            }
            Self::SetGameIdentity { cert_sha256, .. } => {
                if cert_sha256.0.len() != 32 {
                    return Err("certificate fingerprint");
                }
            }
            Self::Kick { player, .. } => {
                if !valid_text(player, crate::token::MAX_NAME_BYTES) {
                    return Err("player");
                }
            }
            Self::SetAttributes { attributes, .. } => {
                if !attributes_ok(attributes, limits.max_attributes, limits) {
                    return Err("attributes");
                }
            }
            Self::SetCandidates { candidates, .. } => {
                if !candidates_ok(candidates, limits) {
                    return Err("candidates size");
                }
            }
            Self::UploadMigrationState { state, .. } => {
                if state.0.len() > limits.max_migration_state_bytes {
                    return Err("state size");
                }
            }
            Self::EnqueueTicket(ticket) => validate_ticket(ticket, limits)?,
        }
        Ok(())
    }
}
fn attributes_ok(attributes: &Attributes, max: usize, limits: &OnlineLimits) -> bool {
    valid_attributes(
        attributes,
        max,
        limits.max_attribute_key_bytes,
        limits.max_attribute_value_bytes,
    )
}

fn candidates_ok(blob: &Blob, limits: &OnlineLimits) -> bool {
    blob.0.len() <= limits.max_candidates_bytes
}

fn validate_create(create: &CreateSession, limits: &OnlineLimits) -> Result<(), &'static str> {
    if !valid_text(&create.name, limits.max_name_bytes) {
        return Err("session name");
    }
    if !valid_ident(&create.mode, MAX_IDENT_BYTES) {
        return Err("mode");
    }
    if create.capacity == 0 || create.capacity > limits.max_capacity {
        return Err("capacity");
    }
    if !attributes_ok(&create.attributes, limits.max_attributes, limits) {
        return Err("attributes");
    }
    if create
        .candidates
        .as_ref()
        .is_some_and(|b| !candidates_ok(b, limits))
    {
        return Err("candidates size");
    }
    Ok(())
}

fn validate_list(
    filter: &SessionFilter,
    limit: u16,
    limits: &OnlineLimits,
) -> Result<(), &'static str> {
    if limit == 0 || usize::from(limit) > limits.max_list_page {
        return Err("page size");
    }
    if filter
        .mode
        .as_ref()
        .is_some_and(|m| !valid_ident(m, MAX_IDENT_BYTES))
    {
        return Err("filter mode");
    }
    if filter
        .name_prefix
        .as_ref()
        .is_some_and(|p| !valid_text(p, limits.max_name_bytes))
    {
        return Err("filter name");
    }
    if !attributes_ok(&filter.attributes, limits.max_filter_attributes, limits) {
        return Err("filter attributes");
    }
    Ok(())
}

fn validate_ticket(ticket: &TicketSpec, limits: &OnlineLimits) -> Result<(), &'static str> {
    if !valid_ident(&ticket.mode, MAX_IDENT_BYTES) {
        return Err("mode");
    }
    if !valid_ident(&ticket.region, MAX_IDENT_BYTES) {
        return Err("region");
    }
    if !(0..=MAX_RATING).contains(&ticket.rating) {
        return Err("rating");
    }
    if ticket.party_size == 0 || ticket.party_size > limits.max_party_size {
        return Err("party size");
    }
    if !attributes_ok(&ticket.attributes, limits.max_attributes, limits) {
        return Err("attributes");
    }
    if ticket.latencies.len() > limits.max_latency_entries
        || ticket
            .latencies
            .keys()
            .any(|region| !valid_ident(region, MAX_IDENT_BYTES))
    {
        return Err("latencies");
    }
    if ticket
        .candidates
        .as_ref()
        .is_some_and(|b| !candidates_ok(b, limits))
    {
        return Err("candidates size");
    }
    Ok(())
}
