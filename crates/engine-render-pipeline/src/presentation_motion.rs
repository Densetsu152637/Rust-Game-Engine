//! Fixed-tick presentation data shared by scene draws and custom features.
use bevy_ecs::prelude::{Entity, Resource};
use std::collections::HashMap;
use std::sync::Arc;

/// World-space translations in the current floating-origin frame.
#[derive(Clone, Copy, Debug)]
pub struct TickPositions {
    /// Simulation identity, including its generation.
    pub entity: Entity,
    /// Changes on explicit discontinuities such as a short teleport.
    pub revision: u64,
    /// Last tick, absent on a discontinuity or the first sample.
    pub previous: Option<[f32; 3]>,
    /// Latest completed simulation tick.
    pub current: [f32; 3],
}

/// Read-only snapshot for a redraw. The map is shared across redraws of a tick.
#[derive(Resource, Clone, Debug)]
pub struct PresentationInterpolation {
    /// Weight of the current tick, between zero and one.
    pub fraction: f32,
    /// Positions by authored ID or `entity:<bits>` for runtime entities.
    pub positions: Arc<HashMap<String, TickPositions>>,
}

impl PresentationInterpolation {
    /// Presented translation of a tracked draw, snapping to current without history.
    pub fn position(&self, id: &str) -> Option<[f32; 3]> {
        let sample = self.positions.get(id)?;
        let Some(previous) = sample.previous else {
            return Some(sample.current);
        };
        Some(std::array::from_fn(|axis| {
            previous[axis] * (1.0 - self.fraction) + sample.current[axis] * self.fraction
        }))
    }
}
