//! Previous deformed vertex streams of a single view.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Identity of a vertex correspondence across frames. Change the revision for
/// remapping with identical indices, including changes to non-indexed order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionKey {
    owner: u64,
    revision: u64,
    level: usize,
    topology: u64,
}

impl MotionKey {
    /// Fingerprint the selected index order and vertex count for one generation.
    pub fn new(owner: u64, revision: u64, level: usize, vertices: usize, indices: &[u32]) -> Self {
        let mut hash = DefaultHasher::new();
        (vertices, indices).hash(&mut hash);
        Self {
            owner,
            revision,
            level,
            topology: hash.finish(),
        }
    }
}

type Poses<T> = HashMap<String, (MotionKey, T)>;

/// Transactional per-view history. Record each opaque draw once in the same
/// transaction as its model transform. An empty commit drops all previous poses.
pub struct PoseHistory<T> {
    presented: Poses<T>,
    pending: Poses<T>,
}

impl<T> Default for PoseHistory<T> {
    fn default() -> Self {
        Self {
            presented: HashMap::new(),
            pending: HashMap::new(),
        }
    }
}

impl<T> PoseHistory<T> {
    /// Stage this draw and borrow its last presented pose if correspondence holds.
    /// On a camera cut the caller ignores the result but still stages the new pose.
    pub fn stage(&mut self, id: &str, key: MotionKey, pose: T) -> Option<&T> {
        self.pending.insert(id.to_owned(), (key, pose));
        let (previous, value) = self.presented.get(id)?;
        (*previous == key).then_some(value)
    }

    /// Advance after a successful scene commit, releasing the previous streams.
    pub fn commit(&mut self) {
        std::mem::swap(&mut self.presented, &mut self.pending);
        self.pending.clear();
    }

    /// Discard the unfinished scene without changing the presented poses.
    pub fn abort(&mut self) {
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_presented_poses_of_this_view_are_eligible() {
        let key = MotionKey::new(7, 0, 0, 3, &[0, 1, 2]);
        let mut left = PoseHistory::default();
        let mut right = PoseHistory::default();
        assert_eq!(left.stage("actor", key, 1), None);
        left.commit();
        assert_eq!(right.stage("actor", key, 2), None);
        right.commit();
        assert_eq!(left.stage("actor", key, 3), Some(&1));
        left.abort();
        assert_eq!(left.stage("actor", key, 4), Some(&1));
        assert_eq!(right.stage("actor", key, 4), Some(&2));
        left.commit();
        left.commit();
        assert_eq!(left.stage("actor", key, 5), None);
    }

    #[test]
    fn replacement_rebinding_level_or_reordered_triangles_reset_history() {
        let mut history = PoseHistory::default();
        let indices = &[0, 1, 2];
        history.stage("actor", MotionKey::new(1, 0, 0, 3, indices), 1);
        history.commit();
        for key in [
            MotionKey::new(2, 0, 0, 3, indices),
            MotionKey::new(1, 1, 0, 3, indices),
            MotionKey::new(1, 0, 1, 3, indices),
            MotionKey::new(1, 0, 0, 4, indices),
            MotionKey::new(1, 0, 0, 3, &[0, 2, 1]),
        ] {
            assert_eq!(history.stage("actor", key, 2), None);
            history.abort();
        }
    }
}
