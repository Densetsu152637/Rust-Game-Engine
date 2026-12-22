//! The weather map: slow noise that makes regions of heavier and lighter cloud.
//!
//! The CPU twin of `engine_cloud_weather` in `wgsl/clouds_medium.wgsl`. A cell of the
//! map is a power of two of base noise cells, so the map repeats with the noise and the
//! wrapped noise origin addresses both: the wind carries the weather with the clouds,
//! and the view march and the shadow map see the same weather.

use super::settings::within;
use crate::error::{Result, ensure};
use crate::fog::{NOISE_PERIOD, cell_value};

/// Allowed sizes of a weather system, in base noise cells.
pub const WEATHER_CELLS: [u32; 6] = [2, 4, 8, 16, 32, 64];
/// Largest offset of the weather map per axis, in metres.
pub const MAX_WEATHER_OFFSET: f32 = 1.0e7;
/// Keeps the lattice values of the map apart from those of the cloud noise.
const WEATHER_SEED: u32 = 0x5EED;

/// Regional weather of a cloud layer. The map has one value per place, from 0 (fair) to
/// 1 (overcast); half of it leaves the settings of the layer as they are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudWeather {
    /// Size of a weather system in base noise cells: one of [`WEATHER_CELLS`].
    pub cells: u32,
    /// Share by which the coverage falls in fair and rises in overcast regions, `0..=1`.
    pub coverage_variation: f32,
    /// Share by which the density falls and rises, `0..=1`.
    pub density_variation: f32,
    /// Share of the layer's thickness that the cloud tops lose in the fairest regions,
    /// `0..=1`.
    pub height_variation: f32,
    /// Selects one of the weather patterns.
    pub seed: u32,
    /// Moves the pattern along world x and z, metres.
    pub offset: [f32; 2],
}

impl Default for CloudWeather {
    fn default() -> Self {
        Self {
            cells: 16,
            coverage_variation: 0.6,
            density_variation: 0.0,
            height_variation: 0.4,
            seed: 0,
            offset: [0.0; 2],
        }
    }
}

/// What the weather makes of a layer at one place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalWeather {
    /// Coverage there, `0..=1`.
    pub coverage: f64,
    /// Factor on the density there, `0..=2`.
    pub density: f64,
    /// Height fraction of the cloud tops there, `0..=1`.
    pub top: f64,
}

impl CloudWeather {
    /// Check every setting against its documented range.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for a value that is not
    /// finite or out of range.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            WEATHER_CELLS.contains(&self.cells),
            "cloud weather cells must be 2, 4, 8, 16, 32 or 64"
        );
        ensure!(
            within(self.coverage_variation, 1.0)
                && within(self.density_variation, 1.0)
                && within(self.height_variation, 1.0),
            "cloud weather variations must be 0..=1"
        );
        ensure!(
            self.offset
                .into_iter()
                .all(|v| v.is_finite() && v.abs() <= MAX_WEATHER_OFFSET),
            "cloud weather offset must be within +-1e7 metres"
        );
        Ok(())
    }

    /// Cells of the map before it repeats.
    pub(super) fn period(&self) -> u32 {
        NOISE_PERIOD / self.cells
    }

    /// Seed of the map's first octave.
    pub(super) fn lattice_seed(&self) -> u32 {
        self.seed.wrapping_add(WEATHER_SEED)
    }

    /// The offset in cells of the map, wrapped to its period.
    pub(super) fn cell_offset(&self, noise_scale: f32) -> [f64; 2] {
        let cell = f64::from(noise_scale) * f64::from(self.cells);
        self.offset
            .map(|v| (f64::from(v) / cell).rem_euclid(f64::from(self.period())))
    }

    /// The map, 0 (fair) to 1 (overcast), at noise-space point `c`.
    pub fn overcast(&self, c: [f64; 3], noise_scale: f32) -> f64 {
        let offset = self.cell_offset(noise_scale);
        let cells = f64::from(self.cells);
        let p = [c[0] / cells - offset[0], c[2] / cells - offset[1]];
        let seed = self.lattice_seed();
        let period = i64::from(self.period());
        let fine = octave(p.map(|v| 2.0 * v), 2 * period, seed.wrapping_add(1));
        let n = (2.0 * octave(p, period, seed) + fine) / 3.0;
        super::model::smoothstep(0.2, 0.8, n)
    }

    /// The layer of `coverage` at noise-space point `c`.
    pub fn local(&self, c: [f64; 3], noise_scale: f32, coverage: f64) -> LocalWeather {
        let overcast = self.overcast(c, noise_scale);
        let swing = 2.0 * overcast - 1.0;
        let coverage = coverage * (1.0 + f64::from(self.coverage_variation) * swing);
        LocalWeather {
            coverage: coverage.clamp(0.0, 1.0),
            density: 1.0 + f64::from(self.density_variation) * swing,
            top: 1.0 - f64::from(self.height_variation) * (1.0 - overcast),
        }
    }
}

/// Value noise in `0..=1` at `p`, repeating after `period` cells (a power of two).
fn octave(p: [f64; 2], period: i64, seed: u32) -> f64 {
    let base = p.map(f64::floor);
    let [u, v] =
        [p[0] - base[0], p[1] - base[1]].map(|t| t * t * t * (t * (t * 6.0 - 15.0) + 10.0));
    let [x, z] = base.map(|v| v as i64);
    let at = |dx: i64, dz: i64| {
        let (x, z) = ((x + dx) & (period - 1), (z + dz) & (period - 1));
        cell_value([x, 0, z], seed)
    };
    let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
    lerp(lerp(at(0, 0), at(1, 0), u), lerp(at(0, 1), at(1, 1), u), v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clouds::{CloudSettings, extinction};

    fn storms() -> CloudWeather {
        CloudWeather {
            cells: 4,
            coverage_variation: 1.0,
            density_variation: 0.5,
            height_variation: 0.8,
            seed: 3,
            offset: [0.0; 2],
        }
    }

    /// Noise-space points of the lattice on a grid across the map.
    fn places() -> impl Iterator<Item = [f64; 3]> {
        (0..400).map(|i| {
            let (x, z) = (f64::from(i % 20), f64::from(i / 20));
            [x * 1.7 + 0.3, 0.5, z * 2.3 + 0.1]
        })
    }

    #[test]
    fn invalid_weather_is_a_typed_error() {
        CloudWeather::default().validate().unwrap();
        let bad: [fn(&mut CloudWeather); 10] = [
            |w| w.cells = 0,
            |w| w.cells = 1,
            |w| w.cells = 12,
            |w| w.cells = 128,
            |w| w.coverage_variation = 1.1,
            |w| w.coverage_variation = f32::NAN,
            |w| w.density_variation = -0.1,
            |w| w.height_variation = f32::INFINITY,
            |w| w.offset[0] = f32::NAN,
            |w| w.offset[1] = -2.0e7,
        ];
        for (index, change) in bad.into_iter().enumerate() {
            let mut weather = CloudWeather::default();
            change(&mut weather);
            let error = weather.validate().unwrap_err();
            assert!(matches!(error, crate::Error::Invalid(_)), "{index}");
            // The layer refuses it too.
            let settings = CloudSettings {
                weather: Some(weather),
                ..Default::default()
            };
            assert!(settings.validate().is_err(), "{index}");
        }
        for cells in WEATHER_CELLS {
            CloudWeather { cells, ..storms() }.validate().unwrap();
        }
    }

    #[test]
    fn the_map_is_bounded_varied_seeded_and_repeats_with_the_noise() {
        let weather = storms();
        let values: Vec<f64> = places().map(|c| weather.overcast(c, 100.0)).collect();
        assert!(values.iter().all(|v| (0.0..=1.0).contains(v)));
        let low = values.iter().copied().fold(1.0, f64::min);
        let high = values.iter().copied().fold(0.0, f64::max);
        assert!(low < 0.2 && high > 0.8, "{low} {high}");
        let other = CloudWeather { seed: 4, ..weather };
        assert!(places().any(|c| other.overcast(c, 100.0) != weather.overcast(c, 100.0)));
        let period = f64::from(NOISE_PERIOD);
        for cells in WEATHER_CELLS {
            let weather = CloudWeather { cells, ..weather };
            for c in places().take(40) {
                let wrapped = [c[0] - period, c[1], c[2] + 2.0 * period];
                let (a, b) = (weather.overcast(c, 100.0), weather.overcast(wrapped, 100.0));
                assert!((a - b).abs() < 1e-9, "{cells} cells: {a} {b}");
            }
        }
    }

    #[test]
    fn the_offset_moves_the_map_in_metres() {
        let weather = storms();
        let moved = CloudWeather {
            offset: [250.0, -730.0],
            ..weather
        };
        for c in places().take(40) {
            let there = [c[0] + 2.5, c[1], c[2] - 7.3];
            let (a, b) = (weather.overcast(c, 100.0), moved.overcast(there, 100.0));
            assert!((a - b).abs() < 1e-9, "{a} {b}");
        }
    }

    #[test]
    fn overcast_places_hold_more_cloud_than_fair_ones() {
        let weather = storms();
        let settings = CloudSettings {
            base_altitude: 0.0,
            top_altitude: 200.0,
            noise_scale: 100.0,
            weather: Some(weather),
            ..Default::default()
        };
        let plain = CloudSettings {
            weather: None,
            ..settings
        };
        let (mut more, mut less) = (0, 0);
        for c in places() {
            let (here, before) = (extinction(&settings, c, 60.0), extinction(&plain, c, 60.0));
            let overcast = weather.overcast(c, 100.0);
            assert!((0.0..=1.5 * f64::from(settings.density)).contains(&here));
            if overcast > 0.5 {
                assert!(here >= before, "{overcast}: {here} {before}");
                more += u32::from(here > before);
            } else if here < before {
                less += 1;
            }
        }
        assert!(more > 20 && less > 20, "{more} {less}");
        // Variations of zero are the layer without weather.
        let still = CloudSettings {
            weather: Some(CloudWeather {
                coverage_variation: 0.0,
                density_variation: 0.0,
                height_variation: 0.0,
                ..weather
            }),
            ..settings
        };
        for c in places() {
            assert_eq!(extinction(&still, c, 60.0), extinction(&plain, c, 60.0));
        }
    }

    #[test]
    fn fair_places_have_lower_tops() {
        let weather = CloudWeather {
            height_variation: 1.0,
            ..storms()
        };
        for c in places() {
            let local = weather.local(c, 100.0, 0.5);
            assert!((local.top - weather.overcast(c, 100.0)).abs() < 1e-12);
            assert!((0.0..=1.0).contains(&local.coverage));
        }
        // Without noise only the height is left to vary.
        let settings = CloudSettings {
            base_altitude: 0.0,
            top_altitude: 200.0,
            noise_scale: 100.0,
            noise_amount: 0.0,
            weather: Some(CloudWeather {
                coverage_variation: 0.0,
                density_variation: 0.0,
                ..weather
            }),
            ..Default::default()
        };
        let mut cut = 0;
        for c in places() {
            let top = weather.overcast(c, 100.0) * 200.0;
            assert_eq!(extinction(&settings, c, top + 0.01), 0.0);
            cut += u32::from(top < 150.0);
        }
        assert!(cut > 20, "{cut}");
    }
}
