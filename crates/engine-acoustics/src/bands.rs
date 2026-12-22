//! Band layout migration: reading per-band values authored for the former
//! four-band layout (125 / 500 / 2000 / 8000 Hz) into the current
//! [`BANDS`]-band layout.
//!
//! # Rule
//!
//! A value list is treated as samples of a curve over log-frequency. Each
//! current band centre takes the value interpolated linearly in value over
//! `log2(frequency)` between the two nearest sample frequencies, and the
//! nearest sample's value outside the sampled range (clamped, never
//! extrapolated). For the four-band layout that gives, at the octave centres
//! 63 Hz to 8 kHz: `[v0, v0, (v0 + v1) / 2, v1, (v1 + v2) / 2, v2, (v2 + v3) /
//! 2, v3]`.
//!
//! Linear interpolation is a convex combination of the neighbouring samples,
//! so values stay within `[min, max]` of the input, unit-interval values stay
//! in the unit interval, and a pointwise inequality between two lists (such as
//! `transmission <= absorption`) still holds after both are migrated.
//!
//! Air absorption in dB/m is the exception ([`from_legacy_air_bands`],
//! [`serde_air_bands`]): it grows roughly as a power of frequency, so linear
//! interpolation of the value overestimates it between samples (about twice
//! the ISO 9613-1 value at 4 kHz). Air values are interpolated linearly in
//! `log(value)` over `log2(frequency)` (a power law between samples), and the
//! 63 Hz band extends the 125-500 Hz power law downwards with its exponent
//! clamped to `[0, 2]`. A segment with a zero or negative end falls back to
//! the linear rule (and the low band to the clamped end value).
//!
//! Serialised band lists ([`serde_bands`]) accept either length and always
//! write the current length.

use crate::{BANDS, BandGains};
use engine_audio::acoustic::BAND_CENTERS_HZ;

/// Band count of the former layout.
pub const LEGACY_BANDS: usize = 4;
/// Centre frequencies of the former layout, in hertz.
pub const LEGACY_BAND_CENTERS_HZ: [f32; LEGACY_BANDS] = [125.0, 500.0, 2000.0, 8000.0];

/// Value at `frequency_hz` of the curve through `(frequency, value)` samples
/// sorted by ascending frequency: linear in value over `log2(frequency)`
/// between samples, clamped to the end values outside them. An empty sample
/// list gives 0.
#[must_use]
pub fn interpolate_log_frequency(samples: &[(f32, f32)], frequency_hz: f32) -> f32 {
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return 0.0;
    };
    if frequency_hz <= first.0 {
        return first.1;
    }
    if frequency_hz >= last.0 {
        return last.1;
    }
    samples
        .windows(2)
        .find(|w| frequency_hz <= w[1].0)
        .map_or(last.1, |w| {
            let (lo, hi) = (w[0], w[1]);
            let t = (frequency_hz / lo.0).log2() / (hi.0 / lo.0).log2();
            lo.1 + t * (hi.1 - lo.1)
        })
}

/// Values sampled at `samples` frequencies, resampled to the current band
/// centres by [`interpolate_log_frequency`].
#[must_use]
pub fn resample_to_bands(samples: &[(f32, f32)]) -> BandGains {
    BAND_CENTERS_HZ.map(|f| interpolate_log_frequency(samples, f))
}

/// Maps a four-band list (125 / 500 / 2000 / 8000 Hz) to the current bands by
/// the module's rule.
#[must_use]
pub fn from_legacy_bands(values: [f32; LEGACY_BANDS]) -> BandGains {
    let samples: [(f32, f32); LEGACY_BANDS] =
        std::array::from_fn(|i| (LEGACY_BAND_CENTERS_HZ[i], values[i]));
    resample_to_bands(&samples)
}

/// Maps a four-band air absorption list (dB/m at 125 / 500 / 2000 / 8000 Hz)
/// to the current bands by the power-law rule of the module documentation.
#[must_use]
pub fn from_legacy_air_bands(values: [f32; LEGACY_BANDS]) -> BandGains {
    let linear = from_legacy_bands(values);
    let log2 = |f: f32| f.log2();
    std::array::from_fn(|k| {
        let f = BAND_CENTERS_HZ[k];
        let i = LEGACY_BAND_CENTERS_HZ
            .windows(2)
            .position(|w| f <= w[1])
            .unwrap_or(LEGACY_BANDS - 2);
        let (f0, f1) = (LEGACY_BAND_CENTERS_HZ[i], LEGACY_BAND_CENTERS_HZ[i + 1]);
        let (v0, v1) = (values[i], values[i + 1]);
        if v0 <= 0.0 || v1 <= 0.0 || f >= f1 {
            return linear[k];
        }
        let slope = (v1 / v0).log2() / (log2(f1) - log2(f0));
        let slope = if f < f0 { slope.clamp(0.0, 2.0) } else { slope };
        v0 * (slope * (log2(f) - log2(f0))).exp2()
    })
}

/// Converts an air absorption list of either length (four values by
/// [`from_legacy_air_bands`]); `None` for any other length.
#[must_use]
pub fn air_bands_from_slice(values: &[f32]) -> Option<BandGains> {
    if let Ok(current) = <BandGains>::try_from(values) {
        return Some(current);
    }
    <[f32; LEGACY_BANDS]>::try_from(values)
        .ok()
        .map(from_legacy_air_bands)
}

/// Converts a band list of either length; `None` for any other length.
#[must_use]
pub fn bands_from_slice(values: &[f32]) -> Option<BandGains> {
    if let Ok(current) = <BandGains>::try_from(values) {
        return Some(current);
    }
    <[f32; LEGACY_BANDS]>::try_from(values)
        .ok()
        .map(from_legacy_bands)
}

/// Serde adapters for band lists that accept the current or the four-band
/// layout (see the module rule) and write the current layout.
pub mod serde_bands {
    use super::{BANDS, BandGains, LEGACY_BANDS, bands_from_slice};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    fn convert<E: Error>(values: &[f32]) -> Result<BandGains, E> {
        bands_from_slice(values).ok_or_else(|| {
            E::custom(format!(
                "expected {BANDS} band values (63 Hz to 8 kHz) or {LEGACY_BANDS} (125, 500, 2000, 8000 Hz), got {}",
                values.len()
            ))
        })
    }

    /// Writes the band list as a sequence.
    ///
    /// # Errors
    /// Passes on the serializer's error.
    pub fn serialize<S: Serializer>(values: &BandGains, s: S) -> Result<S::Ok, S::Error> {
        serde::Serialize::serialize(values, s)
    }

    /// Reads a band list of either layout.
    ///
    /// # Errors
    /// Passes on the deserializer's error, and rejects a list that has neither the current
    /// nor the four-band length.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BandGains, D::Error> {
        let values = Vec::<f32>::deserialize(d)?;
        convert(&values)
    }

    /// Adapters for `Option<BandGains>` fields.
    pub mod option {
        use super::{BandGains, convert};
        use serde::{Deserialize, Deserializer, Serializer};

        /// Writes `Some` as a sequence and `None` as null.
        ///
        /// # Errors
        /// Passes on the serializer's error.
        pub fn serialize<S: Serializer>(
            values: &Option<BandGains>,
            s: S,
        ) -> Result<S::Ok, S::Error> {
            serde::Serialize::serialize(values, s)
        }

        /// Reads null or a band list of either layout.
        ///
        /// # Errors
        /// Passes on the deserializer's error, and rejects a list that has neither the current
        /// nor the four-band length.
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<BandGains>, D::Error> {
            Option::<Vec<f32>>::deserialize(d)?
                .map(|v| convert(&v))
                .transpose()
        }
    }
}

/// Serde adapter for an optional air absorption list in dB/m: like
/// [`serde_bands::option`], but four-value lists migrate by
/// [`from_legacy_air_bands`].
pub mod serde_air_bands {
    use super::{BANDS, BandGains, LEGACY_BANDS, air_bands_from_slice};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    /// Writes `Some` as a sequence and `None` as null.
    ///
    /// # Errors
    /// Passes on the serializer's error.
    pub fn serialize<S: Serializer>(values: &Option<BandGains>, s: S) -> Result<S::Ok, S::Error> {
        serde::Serialize::serialize(values, s)
    }

    /// Reads null or an air absorption list of either layout.
    ///
    /// # Errors
    /// Passes on the deserializer's error, and rejects a list that has neither the current
    /// nor the four-band length.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<BandGains>, D::Error> {
        Option::<Vec<f32>>::deserialize(d)?
            .map(|v| {
                air_bands_from_slice(&v).ok_or_else(|| {
                    D::Error::custom(format!(
                        "expected {BANDS} band values (63 Hz to 8 kHz) or {LEGACY_BANDS} (125, 500, 2000, 8000 Hz), got {}",
                        v.len()
                    ))
                })
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_lists_follow_the_documented_rule() {
        let got = from_legacy_bands([0.1, 0.3, 0.5, 0.9]);
        let want = [0.1, 0.1, 0.2, 0.3, 0.4, 0.5, 0.7, 0.9];
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-6, "{got:?}");
        }
    }

    #[test]
    fn legacy_air_lists_follow_a_power_law() {
        // ISO 9613-1 at 10 C, 70 % humidity, dB/m at 125, 500, 2000, 8000 Hz.
        let iso = [0.000_36, 0.001_9, 0.009_6, 0.105];
        let got = from_legacy_air_bands(iso);
        for (k, f) in [(1, 0), (3, 1), (5, 2), (7, 3)] {
            assert!((got[k] - iso[f]).abs() < 1e-7, "{got:?}");
        }
        // 4 kHz: geometric mean of the 2 and 8 kHz values (ISO about 0.0328),
        // where the linear rule gives 0.057.
        assert!((got[6] - (iso[2] * iso[3]).sqrt()).abs() < 1e-6, "{got:?}");
        // 63 Hz extends the 125-500 Hz power law (exponent 1.2 here).
        assert!(got[0] < iso[0] && got[0] > iso[0] / 4.0, "{got:?}");
        // Zeros fall back to the linear rule.
        let zeros = from_legacy_air_bands([0.0, 1.0, 2.0, 4.0]);
        let want = [0.0, 0.0, 0.5, 1.0, 2f32.sqrt(), 2.0, 8f32.sqrt(), 4.0];
        for (g, w) in zeros.iter().zip(want) {
            assert!((g - w).abs() < 1e-5, "{zeros:?}");
        }
    }

    #[test]
    fn interpolation_is_clamped_and_exact_at_samples() {
        let s = [(100.0, 1.0), (400.0, 3.0)];
        assert_eq!(interpolate_log_frequency(&s, 10.0), 1.0);
        assert_eq!(interpolate_log_frequency(&s, 10_000.0), 3.0);
        assert!((interpolate_log_frequency(&s, 200.0) - 2.0).abs() < 1e-6);
        assert_eq!(interpolate_log_frequency(&s, 400.0), 3.0);
        assert_eq!(interpolate_log_frequency(&[], 400.0), 0.0);
    }

    #[test]
    fn slices_of_either_length_convert_and_others_are_rejected() {
        assert_eq!(bands_from_slice(&[0.5; BANDS]), Some([0.5; BANDS]));
        assert_eq!(bands_from_slice(&[0.5; 4]), Some([0.5; BANDS]));
        assert_eq!(bands_from_slice(&[0.5; 5]), None);
    }
}
