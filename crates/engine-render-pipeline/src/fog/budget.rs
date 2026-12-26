//! Optional per-view limits for the fog compute pass.

use super::{FROXEL_SLICES_RANGE, FROXEL_TILES_RANGE, FroxelSettings};
use crate::MAX_LIGHTS;
use crate::error::{Result, ensure};

/// Bounds on a view's froxel dispatch. Directional lights retain their shadows.
/// Apply with [`super::FogControls::set_with_budget`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShaftBudget {
    /// Target pixels per tile edge, rounded up to whole tiles. Must be positive.
    pub tile_pixels: u32,
    /// Maximum depth samples per ray, 8 through 128.
    pub slices: u32,
    /// Maximum local lights per cluster (per view without clustering), in
    /// submitted order after culling. Zero omits local scatter. At most [`MAX_LIGHTS`].
    pub local_lights: u32,
}

impl ShaftBudget {
    pub(super) fn validate(self) -> Result<()> {
        ensure!(self.tile_pixels > 0, "fog tile size must be positive");
        ensure!(
            FROXEL_SLICES_RANGE.contains(&self.slices),
            "fog slice budget must be 8..=128"
        );
        ensure!(
            self.local_lights <= MAX_LIGHTS as u32,
            "fog local light budget exceeds {MAX_LIGHTS}"
        );
        Ok(())
    }

    /// Effective dimensions for a validated grid and render size. Limits are
    /// bounded by the engine minima and never enlarge the authored grid.
    pub fn grid(self, settings: FroxelSettings, size: [u32; 2]) -> [u32; 3] {
        let [columns, rows, slices] = settings.grid;
        let [x, y] = size.map(|pixels| {
            pixels
                .div_ceil(self.tile_pixels.max(1))
                .max(*FROXEL_TILES_RANGE.start())
        });
        let depth = self.slices.max(*FROXEL_SLICES_RANGE.start());
        [x.min(columns), y.min(rows), depth.min(slices)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ViewId;
    use crate::fog::{FogControls, FogFrame, FogSettings, FogViewUniform};

    const BUDGET: ShaftBudget = ShaftBudget {
        tile_pixels: 8,
        slices: 32,
        local_lights: 2,
    };

    #[test]
    fn resizing_and_rounding_respect_authored_limits() {
        let full = FroxelSettings::default();
        assert_eq!(BUDGET.grid(full, [641, 360]), [81, 45, 32]);
        assert_eq!(BUDGET.grid(full, [1, 1]), [16, 16, 32]);
        assert_eq!(BUDGET.grid(full, [u32::MAX; 2]), [160, 90, 32]);
        let small = FroxelSettings {
            grid: [17, 21, 8],
            ..full
        };
        assert_eq!(BUDGET.grid(small, [800, 600]), small.grid);
    }

    #[test]
    fn budget_is_atomic_per_view_and_ordinary_setters_restore_all_lights() {
        let controls = FogControls::default();
        let frame = FogFrame::new(FogSettings::default(), [0.0; 3], 0.0).unwrap();
        let id = ViewId(1);
        let encoded = |id| {
            let fog = controls.view(id).unwrap().unwrap();
            FogViewUniform::new(&fog).medium.origin[3]
        };
        let set = |budget| controls.set_with_budget(id, frame, vec![], budget);
        controls.set(ViewId(2), Some(frame)).unwrap();
        set(BUDGET).unwrap();
        assert_eq!(encoded(id), 3.0);
        assert_eq!(encoded(ViewId(2)), 0.0);
        assert!(
            controls
                .get(id)
                .unwrap()
                .unwrap()
                .settings
                .froxels
                .is_none()
        );
        for (tile_pixels, slices, local_lights) in [(0, 8, 0), (1, 7, 0), (1, 8, u32::MAX)] {
            let invalid = ShaftBudget {
                tile_pixels,
                slices,
                local_lights,
            };
            assert!(set(invalid).is_err());
            assert_eq!(encoded(id), 3.0);
        }
        set(ShaftBudget {
            local_lights: 0,
            ..BUDGET
        })
        .unwrap();
        assert_eq!(encoded(id), 1.0);
        controls.set(id, Some(frame)).unwrap();
        assert_eq!(encoded(id), 0.0);
    }
}
