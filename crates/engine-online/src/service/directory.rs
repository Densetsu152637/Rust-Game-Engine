//! Player data the service consults.
use std::collections::{BTreeMap, BTreeSet};

/// Player data the service consults. The shipped implementation is in memory; production
/// deployments back it with their own account system. Implementations must be fast.
pub trait PlayerDirectory: Send {
    /// Authoritative skill rating; overrides the (untrusted) rating a client claims.
    fn rating(&self, subject: &str) -> Option<i32>;
    /// Banned subjects are refused at authentication even with a valid token.
    fn is_banned(&self, subject: &str) -> bool;
}

/// Bounded in-memory [`PlayerDirectory`].
#[derive(Default)]
pub struct InMemoryDirectory {
    max_entries: usize,
    ratings: BTreeMap<String, i32>,
    banned: BTreeSet<String>,
}
impl InMemoryDirectory {
    /// An empty directory holding at most `max_entries` ratings and as many bans.
    #[must_use]
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            ..Self::default()
        }
    }
    /// False when the table is full.
    pub fn set_rating(&mut self, subject: &str, rating: i32) -> bool {
        if !self.ratings.contains_key(subject) && self.ratings.len() >= self.max_entries {
            return false;
        }
        self.ratings.insert(subject.to_owned(), rating);
        true
    }
    /// Bans `subject`; false when the table is full.
    pub fn ban(&mut self, subject: &str) -> bool {
        if !self.banned.contains(subject) && self.banned.len() >= self.max_entries {
            return false;
        }
        self.banned.insert(subject.to_owned());
        true
    }
    /// Lifts a ban.
    pub fn unban(&mut self, subject: &str) {
        self.banned.remove(subject);
    }
}
impl PlayerDirectory for InMemoryDirectory {
    fn rating(&self, subject: &str) -> Option<i32> {
        self.ratings.get(subject).copied()
    }
    fn is_banned(&self, subject: &str) -> bool {
        self.banned.contains(subject)
    }
}
