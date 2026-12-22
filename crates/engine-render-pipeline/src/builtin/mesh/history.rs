//! Model transforms of the last committed frame, by draw id, for motion
//! vectors. The two maps alternate, so a stable scene allocates no id keys.

use glam::Mat4;
use std::collections::HashMap;

struct Model {
    world_from_local: Mat4,
    /// The recording that wrote this entry; older entries are stale.
    recording: u64,
}

/// Double-buffered model history of one view.
#[derive(Default)]
pub(super) struct ModelHistory {
    committed: HashMap<String, Model>,
    /// The frame being recorded, over the entries of the frame before
    /// `committed`, whose keys are reused.
    pending: HashMap<String, Model>,
    recording: u64,
    /// `pending` holds a complete frame that is neither committed nor aborted.
    recorded: bool,
}

impl ModelHistory {
    /// The transform `id` had in the last committed frame.
    pub(super) fn previous(&self, id: &str) -> Option<Mat4> {
        self.committed.get(id).map(|model| model.world_from_local)
    }

    /// Start recording a frame of `count` models, dropping an unfinished one.
    pub(super) fn begin(&mut self, count: usize) {
        self.recorded = false;
        self.recording = self.recording.wrapping_add(1);
        self.pending
            .reserve(count.saturating_sub(self.pending.len()));
    }

    /// Record the transform of `id` in the frame being recorded.
    pub(super) fn record(&mut self, id: &str, world_from_local: Mat4) {
        let model = Model {
            world_from_local,
            recording: self.recording,
        };
        if let Some(entry) = self.pending.get_mut(id) {
            *entry = model;
        } else {
            self.pending.insert(id.to_owned(), model);
        }
    }

    /// Finish the frame of `count` distinct ids and forget every other id.
    pub(super) fn finish(&mut self, count: usize) {
        if self.pending.len() != count {
            let recording = self.recording;
            self.pending.retain(|_, model| model.recording == recording);
            // Release the memory of a scene that became much smaller.
            self.pending.shrink_to(count.saturating_mul(2));
        }
        self.recorded = true;
    }

    /// Make the finished frame the previous one; no-op without one.
    pub(super) fn commit(&mut self) {
        if std::mem::take(&mut self.recorded) {
            std::mem::swap(&mut self.committed, &mut self.pending);
        }
    }

    /// Discard the finished frame; the last committed one stays.
    pub(super) fn abort(&mut self) {
        self.recorded = false;
    }
}

#[cfg(test)]
mod tests {
    use super::ModelHistory;
    use glam::{Mat4, Vec3};

    fn at(x: f32) -> Mat4 {
        Mat4::from_translation(Vec3::new(x, 0.0, 0.0))
    }

    fn record(history: &mut ModelHistory, models: &[(&str, f32)]) {
        history.begin(models.len());
        for &(id, x) in models {
            history.record(id, at(x));
        }
        history.finish(models.len());
    }

    #[test]
    fn previous_is_the_last_committed_frame() {
        let mut history = ModelHistory::default();
        record(&mut history, &[("a", 1.0)]);
        assert_eq!(history.previous("a"), None, "not committed yet");
        history.commit();
        assert_eq!(history.previous("a"), Some(at(1.0)));
        for x in 2..5 {
            record(&mut history, &[("a", x as f32)]);
            assert_eq!(history.previous("a"), Some(at(x as f32 - 1.0)));
            history.commit();
            history.commit();
            assert_eq!(history.previous("a"), Some(at(x as f32)));
        }
    }

    #[test]
    fn an_id_absent_from_the_last_frame_has_no_history() {
        let mut history = ModelHistory::default();
        for frame in [
            &[("a", 1.0), ("b", 1.0)][..],
            &[("a", 2.0), ("c", 2.0)],
            &[("a", 3.0)],
        ] {
            record(&mut history, frame);
            history.commit();
            for id in ["a", "b", "c"] {
                let expected = frame.iter().find(|model| model.0 == id);
                assert_eq!(history.previous(id), expected.map(|model| at(model.1)));
            }
        }
        record(&mut history, &[]);
        history.commit();
        assert_eq!(history.previous("a"), None);
    }

    #[test]
    fn an_aborted_frame_leaves_the_committed_one() {
        let mut history = ModelHistory::default();
        record(&mut history, &[("a", 1.0)]);
        history.commit();
        record(&mut history, &[("a", 9.0), ("b", 9.0)]);
        history.abort();
        history.commit();
        assert_eq!(history.previous("a"), Some(at(1.0)));
        record(&mut history, &[("a", 2.0)]);
        history.commit();
        assert_eq!(history.previous("a"), Some(at(2.0)));
        assert_eq!(history.previous("b"), None, "only the aborted frame had it");
    }
}
