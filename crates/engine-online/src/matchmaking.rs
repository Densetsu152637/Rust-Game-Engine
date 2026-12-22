//! Rule-based matchmaking core (sans-IO, deterministic).
//!
//! Each [`ModeRules`] defines teams, a skill window that widens with wait time, a latency bound
//! for region compatibility and attribute keys that must be equal. [`Matchmaker::tick`] walks the
//! tickets of every mode oldest-first; each unmatched ticket in turn is the *anchor* of a match
//! attempt. Candidates inside the anchor's current skill window are added closest-rating-first
//! while a common region survives and the party sizes still pack into teams. A match forms only
//! when the teams are exactly full. Iteration order is fully determined by `(enqueue time,
//! ticket id)` so the same inputs always give the same matches.
//!
//! A ticket's *local party* (`party_size`) are players sharing one connection (split-screen
//! guests); remote parties are lobby sessions. The rating is a claim unless the service overrides
//! it from a [`crate::PlayerDirectory`].
use crate::{
    limits::OnlineLimits,
    protocol::{Attributes, Hosting, TicketId, TicketSpec},
};
use engine_network::PeerId;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Matching rules for one game mode.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModeRules {
    /// Name tickets ask for.
    pub name: String,
    /// Teams per match.
    pub team_count: u8,
    /// Players per team.
    pub team_size: u8,
    /// Skill window (rating points) at zero wait.
    pub base_window: u32,
    /// Window growth per full second waited.
    pub widen_per_second: u32,
    /// Upper bound of the skill window.
    pub max_window: u32,
    /// A region is acceptable to a ticket when its measured latency is at most this.
    pub max_latency_ms: u16,
    /// Attribute keys whose values must be equal across a match (missing counts as empty).
    pub must_match: Vec<String>,
    /// Who runs the matched session.
    pub hosting: Hosting,
    /// Tickets older than this expire unmatched.
    pub max_wait_ms: u64,
}
impl Default for ModeRules {
    fn default() -> Self {
        Self {
            name: "duel".into(),
            team_count: 2,
            team_size: 1,
            base_window: 50,
            widen_per_second: 25,
            max_window: 1000,
            max_latency_ms: 120,
            must_match: Vec::new(),
            hosting: Hosting::Player,
            max_wait_ms: 120_000,
        }
    }
}
impl ModeRules {
    /// Players a full match holds.
    pub fn players_per_match(&self) -> usize {
        usize::from(self.team_count) * usize::from(self.team_size)
    }
    fn validate(&self) -> bool {
        crate::text::valid_ident(&self.name, 32)
            && self.team_count >= 1
            && self.team_size >= 1
            && self.players_per_match() <= 64
            && self.max_window >= self.base_window
            && self.max_wait_ms > 0
            && self.must_match.len() <= 8
            && self
                .must_match
                .iter()
                .all(|k| crate::text::valid_ident(k, 24))
    }
    /// Skill window after `wait_ms`: `base + widen * whole seconds`, capped at `max_window`.
    pub fn window(&self, wait_ms: u64) -> u32 {
        let grown = u64::from(self.base_window)
            .saturating_add(u64::from(self.widen_per_second).saturating_mul(wait_ms / 1000));
        grown.min(u64::from(self.max_window)) as u32
    }
}

/// Rules of the reference server when the config lists none.
pub fn default_modes() -> Vec<ModeRules> {
    vec![
        ModeRules::default(),
        ModeRules {
            name: "coop4".into(),
            team_count: 1,
            team_size: 4,
            base_window: 200,
            widen_per_second: 50,
            max_window: 2000,
            ..ModeRules::default()
        },
    ]
}

/// One queued request to be matched.
#[derive(Clone, Debug, PartialEq)]
pub struct Ticket {
    /// Ticket identifier.
    pub id: TicketId,
    /// Transport peer that queued it.
    pub peer: PeerId,
    /// Authenticated player name.
    pub subject: String,
    /// Requested mode.
    pub mode: String,
    /// Home region, always acceptable.
    pub region: String,
    /// Skill rating.
    pub rating: i32,
    /// Players sharing the connection.
    pub party_size: u8,
    /// Values compared for the mode's `must_match` keys.
    pub attributes: Attributes,
    /// Measured latency per region, in milliseconds.
    pub latencies: BTreeMap<String, u16>,
    /// Opaque connectivity candidates.
    pub candidates: Vec<u8>,
    /// RTT to the service, if measured.
    pub rtt_ms: Option<u32>,
    /// Monotonic time of queueing.
    pub enqueued_ms: u64,
}

/// Why a matchmaker or ticket was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MatchError {
    /// No mode has that name.
    UnknownMode,
    /// A ticket limit is reached or ticket IDs ran out.
    QueueFull,
    /// The peer already has a ticket.
    AlreadyQueued,
    /// A value was refused; the text says why.
    Invalid(&'static str),
}

/// A formed match: `teams[i]` are the tickets of team `i`.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchResult {
    /// Mode of the match.
    pub mode: String,
    /// Smallest region acceptable to every ticket.
    pub region: String,
    /// Who runs the matched session.
    pub hosting: Hosting,
    /// The tickets of each team.
    pub teams: Vec<Vec<Ticket>>,
    /// Highest minus lowest rating among the tickets.
    pub rating_spread: i32,
    /// Longest wait among the tickets at match time.
    pub max_wait_ms: u64,
}
impl MatchResult {
    /// Every ticket of the match, team by team.
    pub fn tickets(&self) -> impl Iterator<Item = &Ticket> {
        self.teams.iter().flatten()
    }
}

/// Result of one matching pass.
#[derive(Debug, Default)]
pub struct TickOutput {
    /// Matches formed; their tickets left the queue.
    pub matches: Vec<MatchResult>,
    /// Tickets removed after `max_wait_ms`.
    pub expired: Vec<Ticket>,
}

/// The ticket queue and the mode rules.
pub struct Matchmaker {
    limits: OnlineLimits,
    rules: BTreeMap<String, ModeRules>,
    tickets: BTreeMap<TicketId, Ticket>,
    by_peer: BTreeMap<PeerId, TicketId>,
    next_id: TicketId,
}
impl Matchmaker {
    /// An empty queue for `modes`.
    ///
    /// # Errors
    ///
    /// [`MatchError::Invalid`] for no modes, a duplicate name or rules that are invalid or need
    /// more players than `max_capacity`.
    pub fn new(limits: OnlineLimits, modes: Vec<ModeRules>) -> Result<Self, MatchError> {
        let mut rules = BTreeMap::new();
        for mode in modes {
            if !mode.validate()
                || mode.players_per_match() > usize::from(limits.max_capacity)
                || rules.insert(mode.name.clone(), mode).is_some()
            {
                return Err(MatchError::Invalid("invalid or duplicate mode rules"));
            }
        }
        if rules.is_empty() {
            return Err(MatchError::Invalid("no modes configured"));
        }
        Ok(Self {
            limits,
            rules,
            tickets: BTreeMap::new(),
            by_peer: BTreeMap::new(),
            next_id: 1,
        })
    }
    /// Queued tickets.
    pub fn len(&self) -> usize {
        self.tickets.len()
    }
    /// Whether no ticket is queued.
    pub fn is_empty(&self) -> bool {
        self.tickets.is_empty()
    }
    /// Configured modes, in name order.
    pub fn modes(&self) -> impl Iterator<Item = &ModeRules> {
        self.rules.values()
    }
    /// The peer's queued ticket.
    pub fn ticket_of(&self, peer: PeerId) -> Option<TicketId> {
        self.by_peer.get(&peer).copied()
    }

    /// Queues a ticket for `peer` (one per peer). The spec must already have passed protocol
    /// validation; the mode and party size are checked against the rules here.
    ///
    /// # Errors
    ///
    /// [`MatchError::UnknownMode`]; [`MatchError::Invalid`] for a party of 0 or larger than a
    /// team; [`MatchError::AlreadyQueued`]; [`MatchError::QueueFull`] at `max_tickets` or
    /// `max_tickets_per_mode`, or when ticket IDs are exhausted.
    pub fn enqueue(
        &mut self,
        peer: PeerId,
        subject: &str,
        spec: &TicketSpec,
        rtt_ms: Option<u32>,
        now_ms: u64,
    ) -> Result<TicketId, MatchError> {
        let rules = self.rules.get(&spec.mode).ok_or(MatchError::UnknownMode)?;
        if spec.party_size == 0 || spec.party_size > rules.team_size {
            return Err(MatchError::Invalid("party larger than a team"));
        }
        if self.by_peer.contains_key(&peer) {
            return Err(MatchError::AlreadyQueued);
        }
        let in_mode = self
            .tickets
            .values()
            .filter(|t| t.mode == spec.mode)
            .count();
        if self.tickets.len() >= self.limits.max_tickets
            || in_mode >= self.limits.max_tickets_per_mode
        {
            return Err(MatchError::QueueFull);
        }
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or(MatchError::QueueFull)?;
        self.tickets.insert(
            id,
            Ticket {
                id,
                peer,
                subject: subject.to_owned(),
                mode: spec.mode.clone(),
                region: spec.region.clone(),
                rating: spec.rating,
                party_size: spec.party_size,
                attributes: spec.attributes.clone(),
                latencies: spec.latencies.clone(),
                candidates: spec
                    .candidates
                    .as_ref()
                    .map(|b| b.0.clone())
                    .unwrap_or_default(),
                rtt_ms,
                enqueued_ms: now_ms,
            },
        );
        self.by_peer.insert(peer, id);
        Ok(id)
    }

    /// Cancels `ticket` if it belongs to `peer`.
    pub fn cancel(&mut self, peer: PeerId, ticket: TicketId) -> bool {
        if self.by_peer.get(&peer) != Some(&ticket) {
            return false;
        }
        self.remove(ticket).is_some()
    }
    /// Drops the peer's ticket (disconnect).
    pub fn peer_gone(&mut self, peer: PeerId) -> Option<Ticket> {
        let id = self.by_peer.get(&peer).copied()?;
        self.remove(id)
    }
    fn remove(&mut self, id: TicketId) -> Option<Ticket> {
        let ticket = self.tickets.remove(&id)?;
        self.by_peer.remove(&ticket.peer);
        Some(ticket)
    }

    /// One deterministic matching pass at `now_ms`.
    ///
    /// # Panics
    ///
    /// With overflow checks on, if two ratings of one match differ by more than `i32::MAX`.
    /// Protocol-validated ratings (`0..=MAX_RATING`) cannot.
    pub fn tick(&mut self, now_ms: u64) -> TickOutput {
        let mut output = TickOutput::default();
        let names: Vec<String> = self.rules.keys().cloned().collect();
        for name in names {
            let rules = self.rules[&name].clone();
            for group in self.form_matches(&rules, now_ms) {
                let tickets: Vec<Ticket> = group.iter().filter_map(|id| self.remove(*id)).collect();
                output.matches.push(build_result(&rules, tickets, now_ms));
            }
            let expired: Vec<TicketId> = self
                .tickets
                .values()
                .filter(|t| {
                    t.mode == name && now_ms.saturating_sub(t.enqueued_ms) >= rules.max_wait_ms
                })
                .map(|t| t.id)
                .collect();
            output
                .expired
                .extend(expired.into_iter().filter_map(|id| self.remove(id)));
        }
        output
    }

    /// Ticket IDs of each match that can form now, in formation order.
    fn form_matches(&self, rules: &ModeRules, now_ms: u64) -> Vec<Vec<TicketId>> {
        let mut pool: Vec<&Ticket> = self
            .tickets
            .values()
            .filter(|t| t.mode == rules.name)
            .collect();
        pool.sort_by_key(|t| (t.enqueued_ms, t.id));
        let regions: Vec<BTreeSet<&str>> =
            pool.iter().map(|t| acceptable_regions(t, rules)).collect();
        let mut used = vec![false; pool.len()];
        let mut formed = Vec::new();
        let mut anchors = 0;
        for anchor in 0..pool.len() {
            if used[anchor] {
                continue;
            }
            if anchors >= self.limits.max_anchors_per_tick {
                break;
            }
            anchors += 1;
            if let Some(members) = try_form(rules, &pool, &regions, &used, anchor, now_ms) {
                for &index in &members {
                    used[index] = true;
                }
                formed.push(members.iter().map(|&i| pool[i].id).collect());
            }
        }
        formed
    }
}

fn acceptable_regions<'a>(ticket: &'a Ticket, rules: &ModeRules) -> BTreeSet<&'a str> {
    let mut set: BTreeSet<&str> = ticket
        .latencies
        .iter()
        .filter(|&(_, &ms)| ms <= rules.max_latency_ms)
        .map(|(region, _)| region.as_str())
        .collect();
    set.insert(ticket.region.as_str());
    set
}

fn attributes_match(rules: &ModeRules, a: &Ticket, b: &Ticket) -> bool {
    rules.must_match.iter().all(|key| {
        a.attributes.get(key).map_or("", String::as_str)
            == b.attributes.get(key).map_or("", String::as_str)
    })
}

/// Places party sizes into `team_count` teams of `team_size`, balancing rating sums. Returns the
/// team index per input position, or `None` if the greedy packing fails.
fn assign_teams(rules: &ModeRules, chosen: &[&Ticket]) -> Option<Vec<usize>> {
    let mut order: Vec<usize> = (0..chosen.len()).collect();
    order.sort_by_key(|&i| {
        (
            std::cmp::Reverse(chosen[i].party_size),
            std::cmp::Reverse(chosen[i].rating),
            chosen[i].id,
        )
    });
    let size = usize::from(rules.team_size);
    let mut load = vec![(0usize, 0i64); usize::from(rules.team_count)];
    let mut team_of = vec![0usize; chosen.len()];
    for i in order {
        let party = usize::from(chosen[i].party_size);
        let (team, _) = load
            .iter()
            .enumerate()
            .filter(|(_, (count, _))| count + party <= size)
            .min_by_key(|(index, (_, sum))| (*sum, *index))?;
        load[team].0 += party;
        load[team].1 += i64::from(chosen[i].rating) * party as i64;
        team_of[i] = team;
    }
    Some(team_of)
}

/// Tries to complete a match around `pool[anchor]`; returns pool indices on success.
fn try_form(
    rules: &ModeRules,
    pool: &[&Ticket],
    regions: &[BTreeSet<&str>],
    used: &[bool],
    anchor: usize,
    now_ms: u64,
) -> Option<Vec<usize>> {
    let need = rules.players_per_match();
    let anchor_ticket = pool[anchor];
    let window = i64::from(rules.window(now_ms.saturating_sub(anchor_ticket.enqueued_ms)));
    let mut common: BTreeSet<&str> = regions[anchor].clone();
    let mut candidates: Vec<usize> = (0..pool.len())
        .filter(|&i| {
            i != anchor
                && !used[i]
                && i64::from(pool[i].rating).abs_diff(i64::from(anchor_ticket.rating)) as i64
                    <= window
                && attributes_match(rules, anchor_ticket, pool[i])
                && !regions[i].is_disjoint(&regions[anchor])
        })
        .collect();
    candidates.sort_by_key(|&i| {
        (
            i64::from(pool[i].rating).abs_diff(i64::from(anchor_ticket.rating)),
            pool[i].enqueued_ms,
            pool[i].id,
        )
    });
    let mut members = vec![anchor];
    let mut total = usize::from(anchor_ticket.party_size);
    for i in candidates {
        if total == need {
            break;
        }
        let party = usize::from(pool[i].party_size);
        if total + party > need {
            continue;
        }
        let intersection: BTreeSet<&str> = common.intersection(&regions[i]).copied().collect();
        if intersection.is_empty() {
            continue;
        }
        members.push(i);
        let chosen: Vec<&Ticket> = members.iter().map(|&m| pool[m]).collect();
        if assign_teams(rules, &chosen).is_none() {
            members.pop();
            continue;
        }
        common = intersection;
        total += party;
    }
    (total == need).then_some(members)
}

fn build_result(rules: &ModeRules, tickets: Vec<Ticket>, now_ms: u64) -> MatchResult {
    let refs: Vec<&Ticket> = tickets.iter().collect();
    // Region: smallest acceptable to everyone (non-empty by construction).
    let mut common: Option<BTreeSet<&str>> = None;
    for t in &refs {
        let set = acceptable_regions(t, rules);
        common = Some(match common {
            None => set,
            Some(c) => c.intersection(&set).copied().collect(),
        });
    }
    let region = common
        .and_then(|c| c.first().map(|r| (*r).to_owned()))
        .unwrap_or_default();
    let assignment = assign_teams(rules, &refs).unwrap_or_else(|| vec![0; refs.len()]);
    let min = tickets.iter().map(|t| t.rating).min().unwrap_or(0);
    let max = tickets.iter().map(|t| t.rating).max().unwrap_or(0);
    let max_wait_ms = tickets
        .iter()
        .map(|t| now_ms.saturating_sub(t.enqueued_ms))
        .max()
        .unwrap_or(0);
    let mut teams = vec![Vec::new(); usize::from(rules.team_count)];
    let mut ordered: Vec<(usize, Ticket)> = assignment.into_iter().zip(tickets).collect();
    ordered.sort_by_key(|(team, t)| (*team, t.enqueued_ms, t.id));
    for (team, ticket) in ordered {
        teams[team].push(ticket);
    }
    MatchResult {
        mode: rules.name.clone(),
        region,
        hosting: rules.hosting,
        teams,
        rating_spread: max - min,
        max_wait_ms,
    }
}

#[cfg(test)]
mod tests;
