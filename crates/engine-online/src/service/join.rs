//! Joining a session, with the lock-out for join-code guessing.
use super::OnlineService;
use crate::{
    gate::Now,
    limiter::FailureWindow,
    lobby::{Actor, LobbyError},
    protocol::{Blob, ErrorCode, JoinTarget},
};
use engine_network::PeerId;

impl OnlineService {
    pub(super) fn handle_join(
        &mut self,
        peer: PeerId,
        id: u32,
        actor: &Actor,
        target: &JoinTarget,
        candidates: Option<&Blob>,
        now: Now,
    ) {
        let by_code = matches!(target, JoinTarget::Code { .. });
        if by_code && !self.guess_window_open(&actor.subject, now.mono_ms) {
            // Lock out guessing before the code is even compared. The allowance belongs to the
            // subject, not the connection, so reconnecting does not reset it.
            self.stats.rate_limited = self.stats.rate_limited.saturating_add(1);
            // Attempts made while locked out count too, so persistent guessing escalates
            // to a disconnect.
            self.record_guess_failure(&actor.subject, now.mono_ms);
            let abusive = self.guess_failures(&actor.subject)
                >= self
                    .cfg
                    .limits
                    .join_code_failures_per_peer
                    .saturating_mul(2);
            if abusive {
                return self.reject(
                    peer,
                    id,
                    ErrorCode::RateLimited,
                    "too many join attempts",
                    now,
                );
            }
            return self.error(peer, id, ErrorCode::RateLimited, "too many join attempts");
        }
        match self.lobby.join(actor, target, candidates) {
            Ok(session) => {
                self.drop_ticket_for_session(peer);
                self.session_reply(peer, id, session, false, now);
            }
            Err(error) => {
                if by_code && error == LobbyError::NotFound {
                    self.stats.join_code_failures = self.stats.join_code_failures.saturating_add(1);
                    self.record_guess_failure(&actor.subject, now.mono_ms);
                    self.note_global_code_failure(now.mono_ms);
                }
                self.lobby_error(peer, id, error);
            }
        }
    }

    /// Whether `subject` may still try a join code in the current window. Subjects with no
    /// recorded failures are always allowed; no state is created for them.
    fn guess_window_open(&mut self, subject: &str, now_ms: u64) -> bool {
        self.guessers
            .get_mut(subject)
            .is_none_or(|window| window.open(now_ms))
    }
    fn guess_failures(&self, subject: &str) -> u32 {
        self.guessers
            .get(subject)
            .map_or(0, FailureWindow::failures)
    }
    fn record_guess_failure(&mut self, subject: &str, now_ms: u64) {
        let limits = &self.cfg.limits;
        if !self.guessers.contains_key(subject)
            && self.guessers.len() >= limits.max_tracked_guessers
        {
            // Forget windows that no longer restrict anybody, then, if the table is still full
            // of active ones, the oldest. An attacker cycling through accounts can only push out
            // other guessers' history at the cost of one account per eviction.
            self.guessers.retain(|_, window| !window.is_stale(now_ms));
            if self.guessers.len() >= limits.max_tracked_guessers
                && let Some(oldest) = self
                    .guessers
                    .iter()
                    .min_by_key(|(_, window)| window.started_ms())
                    .map(|(subject, _)| subject.clone())
            {
                self.guessers.remove(&oldest);
            }
        }
        let (max, window_ms) = (
            limits.join_code_failures_per_peer,
            limits.join_code_window_ms,
        );
        self.guessers
            .entry(subject.to_owned())
            .or_insert_with(|| FailureWindow::starting_at(max, window_ms, now_ms))
            .record_failure(now_ms);
    }
    fn note_global_code_failure(&mut self, now_ms: u64) {
        self.global_code_failures.record_failure(now_ms);
        if self.global_code_failures.failures() == self.cfg.limits.join_code_failures_global {
            self.stats.join_code_alarms = self.stats.join_code_alarms.saturating_add(1);
        }
    }
}
