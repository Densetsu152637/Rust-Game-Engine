//! Curl and erosion noise: the CPU twin of `engine_cloud_curl` and
//! `engine_cloud_erode` in `wgsl/clouds_medium.wgsl`.

use crate::fog::{cell_value, value_noise};

/// Frequency of the coarser octave of the erosion noise relative to the base noise.
pub const EROSION_FREQUENCY: f64 = 8.0;
/// Seeds of the erosion octaves and of the two fields of the swirl, from the seed of the
/// clouds. The octaves of the base noise use the first four.
pub(super) const EROSION_SEED: u32 = 32;
pub(super) const CURL_SEED: u32 = 64;

/// Gradient of [`value_noise`] at `c`, per cell.
fn noise_gradient(c: [f64; 3], seed: u32) -> [f64; 3] {
    let base = c.map(f64::floor);
    let f: [f64; 3] = std::array::from_fn(|k| c[k] - base[k]);
    let u = f.map(|t| t * t * t * (t * (t * 6.0 - 15.0) + 10.0));
    let slope = f.map(|t| 30.0 * t * t * (t * (t - 2.0) + 1.0));
    let b = base.map(|v| v as i64);
    std::array::from_fn(|k| {
        // Difference across axis k, interpolated over the other two.
        let (i, j) = ((k + 1) % 3, (k + 2) % 3);
        let mut sum = 0.0;
        for corner in 0..4 {
            let (di, dj) = (corner & 1, corner >> 1);
            let mut cell = b;
            cell[i] += di;
            cell[j] += dj;
            let low = cell_value(cell, seed);
            cell[k] += 1;
            let weight = |d: i64, u: f64| if d == 1 { u } else { 1.0 - u };
            sum += weight(di, u[i]) * weight(dj, u[j]) * (cell_value(cell, seed) - low);
        }
        slope[k] * sum
    })
}

/// The swirl at `c` in cells: the cross product of the gradients of two noise fields,
/// which has no divergence, so it folds the noise without gathering it anywhere.
pub fn curl(c: [f64; 3], seed: u32) -> [f64; 3] {
    let a = noise_gradient(c, seed.wrapping_add(CURL_SEED));
    let b = noise_gradient(c, seed.wrapping_add(CURL_SEED + 1));
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// `shaped`, the share of the full density at `c`, after fine noise ate `amount` of the
/// thin parts away. Full density stays.
pub fn erode(shaped: f64, c: [f64; 3], amount: f64, seed: u32) -> f64 {
    let octave = |frequency: f64, seed: u32| value_noise(c.map(|v| v * frequency), seed);
    let seed = seed.wrapping_add(EROSION_SEED);
    let coarse = octave(EROSION_FREQUENCY, seed);
    let fine = octave(2.0 * EROSION_FREQUENCY, seed.wrapping_add(1));
    let eaten = amount * (2.0 * coarse + fine) / 3.0;
    ((shaped - eaten) / (1.0 - eaten).max(1.0e-3)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clouds::{CloudSettings, extinction};
    use crate::fog::NOISE_PERIOD;

    fn points() -> impl Iterator<Item = [f64; 3]> {
        (0..300).map(|i| {
            let f = f64::from(i);
            [f * 0.371 + 0.2, f * 0.113 + 0.4, f * 0.727 + 0.1]
        })
    }

    #[test]
    fn the_gradient_is_the_slope_of_the_noise() {
        let h = 1.0e-5;
        for c in points() {
            let gradient = noise_gradient(c, 7);
            for k in 0..3 {
                let at = |d: f64| {
                    let mut p = c;
                    p[k] += d;
                    value_noise(p, 7)
                };
                let slope = (at(h) - at(-h)) / (2.0 * h);
                assert!((slope - gradient[k]).abs() < 1e-4, "{c:?} axis {k}");
            }
        }
    }

    #[test]
    fn the_swirl_has_no_divergence_and_repeats_with_the_noise() {
        let h = 1.0e-4;
        let period = f64::from(NOISE_PERIOD);
        let mut sum = 0.0;
        for c in points() {
            // Away from the cell borders, where the second derivatives of the noise jump.
            if c.iter().any(|v| !(0.01..0.99).contains(&v.fract())) {
                continue;
            }
            let divergence: f64 = (0..3)
                .map(|k| {
                    let at = |d: f64| {
                        let mut p = c;
                        p[k] += d;
                        curl(p, 9)[k]
                    };
                    (at(h) - at(-h)) / (2.0 * h)
                })
                .sum();
            assert!(divergence.abs() < 1e-4, "{c:?}: {divergence}");
            let v = curl(c, 9);
            let wrapped = curl([c[0] + period, c[1], c[2] - period], 9);
            assert!((0..3).all(|k| (v[k] - wrapped[k]).abs() < 1e-9));
            sum += v.iter().map(|v| v * v).sum::<f64>().sqrt();
        }
        assert!(sum > 1.0, "the swirl moves the noise: {sum}");
    }

    /// The sizes that `CloudSettings::curl`, the schema and docs/rendering-clouds.md state.
    #[test]
    fn the_swirl_is_as_long_as_documented() {
        const POINTS: u32 = 100_000;
        let (mut sum, mut longest, mut beyond_one) = (0.0, 0.0f64, 0);
        for i in 0..POINTS {
            // A low-discrepancy sequence over one period of the noise.
            let c = [0.819_172_513_4, 0.671_043_606_7, 0.549_700_477_9]
                .map(|step: f64| (f64::from(i) * step).fract() * f64::from(NOISE_PERIOD));
            let length = curl(c, 0).iter().map(|v| v * v).sum::<f64>().sqrt();
            sum += length;
            longest = longest.max(length);
            beyond_one += u32::from(length > 1.0);
        }
        let mean = sum / f64::from(POINTS);
        let share = f64::from(beyond_one) / f64::from(POINTS);
        assert!((0.18..0.22).contains(&mean), "a fifth on average: {mean}");
        assert!((0.001..0.01).contains(&share), "rarely over one: {share}");
        assert!(longest < 3.0, "two to three at most: {longest}");
    }

    #[test]
    fn erosion_only_removes_cloud_and_spares_the_cores() {
        let settings = CloudSettings {
            base_altitude: 0.0,
            top_altitude: 200.0,
            coverage: 0.8,
            ..Default::default()
        };
        let eroded = |erosion| CloudSettings {
            erosion,
            ..settings
        };
        let mut removed = 0;
        for c in points() {
            let at = |s: &CloudSettings| extinction(s, c, 60.0);
            let (none, half, all) = (at(&settings), at(&eroded(0.5)), at(&eroded(1.0)));
            assert!(all <= half && half <= none, "{none} {half} {all}");
            removed += u32::from(all < none);
            assert_eq!(erode(1.0, c, 0.9, 1), 1.0);
            assert_eq!(erode(0.0, c, 0.9, 1), 0.0);
        }
        assert!(removed > 50, "{removed}");
    }

    #[test]
    fn curl_moves_the_clouds_and_zero_leaves_them() {
        let settings = CloudSettings {
            base_altitude: 0.0,
            top_altitude: 200.0,
            coverage: 1.0,
            ..Default::default()
        };
        let curled = CloudSettings {
            curl: 1.0,
            ..settings
        };
        let moved = points()
            .filter(|c| {
                let (a, b) = (
                    extinction(&settings, *c, 60.0),
                    extinction(&curled, *c, 60.0),
                );
                assert!((0.0..=f64::from(settings.density)).contains(&b));
                (a - b).abs() > 0.01 * f64::from(settings.density)
            })
            .count();
        assert!(moved > 100, "{moved}");
    }
}
