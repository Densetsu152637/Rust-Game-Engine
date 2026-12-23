//! The one RGB9E5 encoder and decoder, used by the lightmap loader, the baker and their tests.
//!
//! A texel is one `u32`: 9 bits each for red (lowest), green and blue, then 5 bits for a shared
//! exponent `e` with bias 15. A channel with mantissa `m` is `m * 2^(e - 24)`. This is
//! `Rgb9e5Ufloat` of WebGPU and `GL_RGB9_E5` of `EXT_texture_shared_exponent`. Files hold each
//! word in little-endian byte order.
use super::MAX_HALF;

/// The largest value of a channel: mantissa 511 at exponent 31.
const LARGEST: f32 = 65_408.0;
// Every word decodes to a value that the loader accepts as RGB32F, so a payload of the right
// length has no invalid texel.
const _: () = assert!(LARGEST <= MAX_HALF);

/// `2^exponent`; `exponent` is within -126..=127.
fn power_of_two(exponent: i32) -> f32 {
    f32::from_bits(((exponent + 127) as u32) << 23)
}

/// Encodes linear RGB as a shared-exponent word, each channel rounded to the nearest step.
/// `None` when a channel is not finite, negative or over 65504, the limits of an RGB32F lightmap.
///
/// No channel is off by more than 1/256 of the largest one, or by 2^-25 where that is more, which
/// only concerns texels darker than 2^-17. Values from 65408, the largest that the format holds, up
/// to 65504 become 65408, which is within the same bound.
pub fn encode_rgb9e5(texel: [f32; 3]) -> Option<u32> {
    if !texel.iter().all(|value| (0.0..=MAX_HALF).contains(value)) {
        return None;
    }
    let texel = texel.map(|value| value.min(LARGEST));
    let largest = texel[0].max(texel[1]).max(texel[2]);
    // The exponent of the float is floor(log2); that of zero and of subnormal numbers is -127.
    // The mask drops the sign of a negative zero.
    let floor_log2 = ((largest.to_bits() >> 23) & 0xff) as i32 - 127;
    let exponent = floor_log2.max(-16) + 16;
    // In f64 the product and the rounding are exact.
    let mantissa = |value: f32, exponent: i32| {
        (f64::from(value) * f64::from(power_of_two(24 - exponent))).round() as u32
    };
    // The largest channel can round up to 512, which needs a tenth bit.
    let exponent = exponent + i32::from(mantissa(largest, exponent) == 512);
    let [red, green, blue] = texel.map(|value| mantissa(value, exponent));
    Some(red | (green << 9) | (blue << 18) | ((exponent as u32) << 27))
}

/// The linear RGB value of a shared-exponent word. Every word is valid, and the value is exact.
pub fn decode_rgb9e5(word: u32) -> [f32; 3] {
    let step = power_of_two((word >> 27) as i32 - 24);
    [word, word >> 9, word >> 18].map(|bits| (bits & 0x1ff) as f32 * step)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The documented bound on the error of a channel.
    fn bound(texel: [f32; 3]) -> f32 {
        let largest = texel.into_iter().fold(0.0, f32::max);
        (largest / 256.0).max(power_of_two(-25))
    }

    #[test]
    fn known_words_follow_the_published_layout() {
        // Worked out by hand from `m * 2^(e - 24)`.
        for (texel, word) in [
            ([0.0, 0.0, 0.0], 0),
            ([-0.0, -0.0, -0.0], 0),
            ([1.0, 1.0, 1.0], 0x8402_0100),
            ([1.0, 0.5, 0.25], 0x8101_0100),
            ([4.0, 0.0, 0.0], 0x9000_0100),
            ([0.0, 4.0, 0.0], 0x9002_0000),
            ([0.0, 0.0, 4.0], 0x9400_0000),
            ([65_408.0, 0.0, 0.0], 0xf800_01ff),
            ([power_of_two(-24), 0.0, 0.0], 1),
        ] {
            assert_eq!(encode_rgb9e5(texel), Some(word), "{texel:?}");
            assert_eq!(decode_rgb9e5(word), texel, "{word:#x}");
        }
    }

    #[test]
    fn a_mantissa_that_rounds_up_to_512_raises_the_exponent() {
        // At exponent 24 the step is 1: 511.25 stays, 511.5 is a tie and goes up.
        let encoded = |red: f32| encode_rgb9e5([red, 1.0, 0.0]).unwrap();
        assert_eq!(encoded(511.25), 511 | (1 << 9) | (24 << 27));
        // The other channels are rounded once, at the new step of 2.
        assert_eq!(encoded(511.5), 256 | (1 << 9) | (25 << 27));
        assert_eq!(decode_rgb9e5(encoded(511.5)), [512.0, 2.0, 0.0]);
    }

    #[test]
    fn values_under_the_smallest_step_round_to_the_nearest() {
        let half = power_of_two(-25);
        assert_eq!(encode_rgb9e5([half, 0.0, 0.0]), Some(1));
        for tiny in [half.next_down(), f32::MIN_POSITIVE, f32::from_bits(1)] {
            assert_eq!(encode_rgb9e5([tiny; 3]), Some(0), "{tiny:e}");
        }
    }

    #[test]
    fn values_that_the_loader_refuses_are_not_encoded() {
        let invalid = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -f32::from_bits(1),
            -1.0,
            MAX_HALF.next_up(),
            f32::MAX,
        ];
        for value in invalid {
            for channel in 0..3 {
                let mut texel = [1.0; 3];
                texel[channel] = value;
                assert_eq!(encode_rgb9e5(texel), None, "{texel:?}");
            }
        }
        // The top of the accepted range has no step of its own.
        for value in [LARGEST.next_up(), 65_472.0, MAX_HALF] {
            let word = encode_rgb9e5([value, 0.0, 0.0]).unwrap();
            assert_eq!(decode_rgb9e5(word), [LARGEST, 0.0, 0.0]);
            assert!(value - LARGEST <= bound([value, 0.0, 0.0]));
        }
    }

    #[test]
    fn every_word_decodes_into_the_accepted_range() {
        for exponent in 0..32_u32 {
            for mantissa in 0..512_u32 {
                let (green, blue) = (mantissa / 2, mantissa / 3);
                let word = mantissa | (green << 9) | (blue << 18) | (exponent << 27);
                let texel = decode_rgb9e5(word);
                assert!(
                    texel.iter().all(|v| (0.0..=LARGEST).contains(v)),
                    "{word:#x}"
                );
                // The same colour may have another word, but never another value.
                let again = encode_rgb9e5(texel).unwrap();
                assert_eq!(decode_rgb9e5(again), texel, "{word:#x}");
            }
        }
    }

    #[test]
    fn the_error_is_at_most_one_part_in_256_of_the_largest_channel() {
        // Every exponent of the range and beyond its lower end, with mantissas close together.
        for exponent in -40..16 {
            for step in 0..2048_u16 {
                let largest = power_of_two(exponent) * (1.0 + f32::from(step) / 2048.0);
                if largest > MAX_HALF {
                    continue;
                }
                let share = f32::from(step % 97) / 96.0;
                for texel in [
                    [largest, largest * share, largest * share * share],
                    [largest * share, 0.0, largest],
                ] {
                    let decoded = decode_rgb9e5(encode_rgb9e5(texel).unwrap());
                    for (value, stored) in texel.into_iter().zip(decoded) {
                        assert!(
                            (value - stored).abs() <= bound(texel),
                            "{texel:?} became {decoded:?}"
                        );
                    }
                }
            }
        }
    }
}
