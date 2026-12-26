//! Project proxy deviations as fractions of viewport height.
use crate::{CellKey, Grid, HlodProxy};

const TARGET_HEIGHT: f64 = 0.002;
const HYSTERESIS: f64 = 0.15;

/// One streaming view. Invalid projections conservatively request the base mesh.
#[derive(Clone, Copy, Debug)]
pub struct ProxyView {
    eye: Option<[f64; 3]>,
    height: f64,
}

impl ProxyView {
    /// Perspective eye in absolute coordinates with vertical field of view in radians.
    pub fn perspective(position: [f64; 3], fov_y: f64) -> Self {
        Self {
            eye: Some(position),
            height: if (0.0..std::f64::consts::PI).contains(&fov_y) {
                2.0 * (fov_y * 0.5).tan()
            } else {
                0.0
            },
        }
    }

    /// Orthographic view spanning `height` metres vertically.
    pub fn orthographic(height: f64) -> Self {
        Self { eye: None, height }
    }

    fn span(self, grid: &Grid, key: CellKey) -> f64 {
        let distance = match self.eye {
            Some(eye) if eye.into_iter().all(f64::is_finite) => grid.distance(eye, key),
            Some(_) => return 0.0,
            None => 1.0,
        };
        let span = self.height * distance;
        if span.is_finite() { span.max(0.0) } else { 0.0 }
    }
}

impl HlodProxy {
    /// Select the coarsest level satisfying all views, using the currently displayed
    /// index for hysteresis. Zero denotes the original file. No views selects zero.
    pub fn select_level(
        &self,
        grid: &Grid,
        key: CellKey,
        views: &[ProxyView],
        current: Option<usize>,
    ) -> usize {
        if self.levels.is_empty() || views.is_empty() {
            return 0;
        }
        let span = views
            .iter()
            .map(|view| view.span(grid, key))
            .fold(f64::INFINITY, f64::min);
        let budget_mm = span * TARGET_HEIGHT * 1000.0;
        self.levels
            .iter()
            .enumerate()
            .take_while(|(index, level)| {
                let factor = match current {
                    Some(shown) if *index < shown => 1.0 + HYSTERESIS,
                    Some(_) => 1.0 - HYSTERESIS,
                    None => 1.0,
                };
                f64::from(level.error_mm) <= budget_mm * factor
            })
            .count()
    }

    /// Resolve a selected index. An unknown index falls back to the original mesh.
    pub fn level_file(&self, index: usize) -> &str {
        match index.checked_sub(1).and_then(|i| self.levels.get(i)) {
            Some(level) => &level.file,
            None => &self.file,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PartitionManifest;

    fn parse(levels: &str) -> Result<PartitionManifest, crate::ManifestError> {
        let json = format!(
            r#"{{"schema":1,"cell_size":10,"cells":[{{"key":[0,0,0],"file":"a",
                "hlod":{{"file":"fine"{levels}}}}}]}}"#
        );
        PartitionManifest::from_json(json.as_bytes())
    }

    #[test]
    fn legacy_and_invalid_levels() {
        let old = parse("").unwrap();
        assert!(!old.to_json().contains("levels"));
        assert!(parse(r#","levels":[{"file":"../m","error_mm":5}]"#).is_err());
        assert!(parse(r#","levels":[{"file":"m","error_mm":0}]"#).is_err());
        let repeated = r#","levels":[{"file":"m","error_mm":5},{"file":"n","error_mm":5}]"#;
        assert!(parse(repeated).is_err());
    }

    #[test]
    fn strictest_projection_and_bidirectional_hysteresis() {
        let levels = r#","levels":[{"file":"m","error_mm":200},{"file":"n","error_mm":400}]"#;
        let manifest = parse(levels).unwrap();
        let proxy = manifest.cells[0].hlod.as_ref().unwrap();
        let grid = manifest.grid().unwrap();
        let select = |views: &[ProxyView], shown| {
            proxy.select_level(&grid, CellKey::default(), views, shown)
        };
        let eye = |x| ProxyView::perspective([x, 0.0, 0.0], std::f64::consts::FRAC_PI_2);
        assert_eq!(select(&[eye(-150.0)], None), 2);
        assert_eq!(select(&[eye(-150.0), eye(-75.0)], None), 1);
        let ortho = ProxyView::orthographic(90.0);
        assert_eq!(select(&[eye(-150.0), ortho], None), 0);
        assert_eq!(select(&[eye(-52.0)], Some(0)), 0);
        assert_eq!(select(&[eye(-48.0)], Some(1)), 1);
        assert_eq!(select(&[eye(-39.0)], Some(1)), 0);
        assert_eq!(select(&[eye(-60.0)], Some(0)), 1);
        assert_eq!(select(&[], Some(2)), 0);
        assert_eq!(select(&[eye(f64::NAN)], None), 0);
    }
}
