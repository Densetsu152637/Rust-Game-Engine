//! Bounded memory of consumed single-use nonces.
use super::{CertFingerprint, NONCE_BYTES, TokenError};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) struct ReplayEntry {
    expiry: u64,
    fingerprint: CertFingerprint,
    seq: u64,
}
#[derive(Default)]
pub(super) struct ReplayCache {
    pub(super) by_nonce: HashMap<[u8; NONCE_BYTES], ReplayEntry>,
    by_expiry: BTreeSet<(u64, [u8; NONCE_BYTES])>,
    /// Each fingerprint's live nonces in insertion order (oldest first).
    by_fingerprint: HashMap<CertFingerprint, BTreeMap<u64, [u8; NONCE_BYTES]>>,
    next_seq: u64,
}
impl ReplayCache {
    fn remove(&mut self, nonce: [u8; NONCE_BYTES]) {
        let Some(entry) = self.by_nonce.remove(&nonce) else {
            return;
        };
        self.by_expiry.remove(&(entry.expiry, nonce));
        if let Some(live) = self.by_fingerprint.get_mut(&entry.fingerprint) {
            live.remove(&entry.seq);
            if live.is_empty() {
                self.by_fingerprint.remove(&entry.fingerprint);
            }
        }
    }
    fn prune(&mut self, now: u64) {
        while let Some(&(expiry, nonce)) = self.by_expiry.first() {
            if expiry >= now {
                break;
            }
            self.remove(nonce);
        }
    }
    pub(super) fn live_for(&self, fingerprint: &CertFingerprint) -> usize {
        self.by_fingerprint
            .get(fingerprint)
            .map_or(0, BTreeMap::len)
    }
    /// Remembers `nonce` until `retain_until`. Fails when already present, or when the cache is
    /// full of other fingerprints' nonces. A fingerprint at its share evicts its own oldest
    /// nonce first (that old token becomes replayable again, but only by the holder of the
    /// certificate it is bound to).
    pub(super) fn insert(
        &mut self,
        nonce: [u8; NONCE_BYTES],
        fingerprint: CertFingerprint,
        retain_until: u64,
        now: u64,
        limits: (usize, usize),
    ) -> Result<(), TokenError> {
        let (capacity, per_fingerprint) = limits;
        self.prune(now);
        if self.by_nonce.contains_key(&nonce) {
            return Err(TokenError::Replayed);
        }
        let share = per_fingerprint.clamp(1, (capacity / 2).max(1));
        if self.live_for(&fingerprint) >= share
            && let Some(oldest) = self
                .by_fingerprint
                .get(&fingerprint)
                .and_then(|live| live.first_key_value())
                .map(|(_, &nonce)| nonce)
        {
            self.remove(oldest);
        }
        if self.by_nonce.len() >= capacity {
            return Err(TokenError::ReplayCacheFull);
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.by_nonce.insert(
            nonce,
            ReplayEntry {
                expiry: retain_until,
                fingerprint,
                seq,
            },
        );
        self.by_expiry.insert((retain_until, nonce));
        self.by_fingerprint
            .entry(fingerprint)
            .or_default()
            .insert(seq, nonce);
        Ok(())
    }
}
