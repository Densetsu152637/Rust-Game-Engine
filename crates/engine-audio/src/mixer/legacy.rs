//! The legacy per-voice path: linear interpolation and equal-power panning.

use super::{Voice, VoiceInput};
use crate::{Attenuation, Listener, SpatialOptions};

/// The legacy per-voice synthesis loop (linear interpolation, equal-power pan).
pub(super) fn render_legacy(
    voice: &mut Voice,
    rate: u32,
    out: &mut [[f32; 2]],
    volume: f32,
    spatial: [f32; 2],
) {
    let clip = match &mut voice.input {
        VoiceInput::Clip(clip) => clip,
        VoiceInput::Stream(stream) => {
            stream.render(rate, voice.options.pitch, out.len(), |i, sample| {
                let sample = if voice.options.spatial.enabled {
                    [(sample[0] + sample[1]) * 0.5; 2]
                } else {
                    sample
                };
                for c in 0..2 {
                    out[i][c] += sample[c] * volume * spatial[c];
                }
            });
            return;
        }
    };
    let frames = clip.frames();
    let step = f64::from(clip.sample_rate()) / f64::from(rate) * f64::from(voice.options.pitch);
    for frame in out {
        if voice.cursor >= frames as f64 {
            if !voice.options.looped {
                break;
            }
            voice.cursor %= frames as f64;
        }
        let first = voice.cursor as usize;
        let second = if first + 1 < frames {
            first + 1
        } else if voice.options.looped {
            0
        } else {
            first
        };
        let alpha = (voice.cursor - first as f64) as f32;
        for channel in 0..2 {
            let sample = |index| {
                if voice.options.spatial.enabled && clip.channels() == 2 {
                    (clip.samples()[index * 2] + clip.samples()[index * 2 + 1]) * 0.5
                } else {
                    clip.samples()[index * clip.channels() as usize
                        + if clip.channels() == 1 { 0 } else { channel }]
                }
            };
            let a = sample(first);
            let b = sample(second);
            frame[channel] += (a + (b - a) * alpha) * volume * spatial[channel];
        }
        voice.cursor += step;
    }
}

/// Mono source signal for an acoustic voice (stereo clips are downmixed, as
/// on the legacy spatial path); returns the frames produced before a one-shot
/// clip ended. The rest of `out` stays zero.
pub(super) fn read_mono(voice: &mut Voice, rate: u32, out: &mut [f32]) -> usize {
    let clip = match &mut voice.input {
        VoiceInput::Clip(clip) => clip,
        VoiceInput::Stream(stream) => {
            return stream.render(rate, voice.options.pitch, out.len(), |i, sample| {
                out[i] = (sample[0] + sample[1]) * 0.5;
            });
        }
    };
    let frames = clip.frames();
    let step = f64::from(clip.sample_rate()) / f64::from(rate) * f64::from(voice.options.pitch);
    let samples = clip.samples();
    let stereo = clip.channels() == 2;
    let sample = |index: usize| {
        if stereo {
            (samples[index * 2] + samples[index * 2 + 1]) * 0.5
        } else {
            samples[index]
        }
    };
    for (i, o) in out.iter_mut().enumerate() {
        if voice.cursor >= frames as f64 {
            if !voice.options.looped {
                return i;
            }
            voice.cursor %= frames as f64;
        }
        let first = voice.cursor as usize;
        let second = if first + 1 < frames {
            first + 1
        } else if voice.options.looped {
            0
        } else {
            first
        };
        let alpha = (voice.cursor - first as f64) as f32;
        let a = sample(first);
        let b = sample(second);
        *o = a + (b - a) * alpha;
        voice.cursor += step;
    }
    out.len()
}

pub(super) fn spatial_gains(source: SpatialOptions, listener: Listener) -> [f32; 2] {
    if !source.enabled {
        return [1.0; 2];
    }
    let delta: [f64; 3] =
        std::array::from_fn(|i| f64::from(source.position[i]) - f64::from(listener.position[i]));
    let distance = delta[0].hypot(delta[1]).hypot(delta[2]);
    let mut volume = 1.0;
    if source.attenuation != Attenuation::None {
        if distance >= f64::from(source.max_distance) {
            return [0.0; 2];
        }
        let min = f64::from(source.min_distance);
        let d = distance.max(min);
        volume = match source.attenuation {
            Attenuation::Linear => (1.0
                - f64::from(source.rolloff) * (d - min) / (f64::from(source.max_distance) - min))
                .clamp(0.0, 1.0),
            _ => min / (min + f64::from(source.rolloff) * (d - min)),
        };
    }
    let f = listener.forward.map(f64::from);
    let u = listener.up.map(f64::from);
    let r = [
        f[1] * u[2] - f[2] * u[1],
        f[2] * u[0] - f[0] * u[2],
        f[0] * u[1] - f[1] * u[0],
    ];
    let length = r[0].hypot(r[1]).hypot(r[2]);
    let pan = if distance > 0.0 {
        ((delta[0] * r[0] + delta[1] * r[1] + delta[2] * r[2]) / (distance * length))
            .clamp(-1.0, 1.0)
    } else {
        0.0
    };
    [
        (volume * ((1.0 - pan) / 2.0).sqrt()) as f32,
        (volume * ((1.0 + pan) / 2.0).sqrt()) as f32,
    ]
}
