//! Hysteretic occlusion of the voices, behind the `acoustics.occlusion_changed` events.
use std::collections::BTreeMap;

/// A source becomes occluded below this visible fraction ...
pub const OCCLUDED_BELOW: f32 = 0.3;
/// ... and is audible again above this one.
pub const VISIBLE_ABOVE: f32 = 0.7;

/// Hysteretic occlusion state per voice.
#[derive(Debug, Default)]
pub struct Occlusion {
    states: BTreeMap<u64, bool>,
}
impl Occlusion {
    /// Feed a visible fraction. `Some(occluded)` is returned exactly when the
    /// state crosses a threshold (enter below 0.3, exit above 0.7).
    pub fn update(&mut self, id: u64, visible: f32) -> Option<bool> {
        let state = self.states.entry(id).or_insert(false);
        let next = if *state {
            visible <= VISIBLE_ABOVE
        } else {
            visible < OCCLUDED_BELOW
        };
        (std::mem::replace(state, next) != next).then_some(next)
    }
    /// Forget the voices for which `live` is false.
    pub fn retain(&mut self, live: impl Fn(u64) -> bool) {
        self.states.retain(|id, _| live(*id));
    }
    /// Whether the voice `id` is occluded; an unknown voice is not.
    pub fn is_occluded(&self, id: u64) -> bool {
        self.states.get(&id).copied().unwrap_or(false)
    }
}
