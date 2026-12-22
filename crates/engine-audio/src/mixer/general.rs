//! The bus-structured mixing path: acoustic voices, bus effects and the late field.

use super::{
    Mixer, empty_frame,
    legacy::{read_mono, render_legacy, spatial_gains},
};
use crate::Bus;
use crate::acoustic::{EffectContext, MAX_CONVOLUTION_VOICES};
use crate::dsp::{
    BLOCK,
    voice::{Context, Send},
};

impl Mixer {
    /// Bus-structured path: acoustic voices, bus effects and the late field.
    pub(super) fn mix_general(&mut self, output: &mut [f32]) {
        let frames = output.len() / 2;
        let rate = self.config.sample_rate;
        self.prepare_voices(frames);
        let empty = empty_frame();
        let out = output.as_chunks_mut::<2>().0;
        let mut start = 0;
        while start < frames {
            let n = BLOCK.min(frames - start);
            let mut buses = [[[0.0f32; 2]; BLOCK]; 4];
            let mut shared = [0.0f32; BLOCK];
            let mut heroes = [[0.0f32; BLOCK]; MAX_CONVOLUTION_VOICES];
            self.render_voices(n, &mut buses, &mut shared, &mut heroes);
            let cursor = self.frame_cursor + start as u64;
            self.process_bus_effects(n, &mut buses, cursor);
            let (master, rest) = buses.split_at_mut(1);
            let master = &mut master[0][..n];
            for bus in rest.iter() {
                for (m, b) in master.iter_mut().zip(bus) {
                    m[0] += b[0];
                    m[1] += b[1];
                }
            }
            let (active, fading) = self
                .acoustic
                .as_ref()
                .map_or((&empty, &empty), |c| (c.active(), c.fading()));
            self.engine
                .late(active, fading, &shared[..n], &heroes, master);
            for m in master.iter_mut() {
                m[0] *= self.gains[0];
                m[1] *= self.gains[0];
            }
            if let Some(effect) = &mut self.effects[Bus::Master.index()] {
                effect.process(
                    master,
                    &EffectContext {
                        sample_rate: rate,
                        bus: Bus::Master,
                        frame_cursor: cursor,
                    },
                );
            }
            for (o, m) in out[start..start + n].iter_mut().zip(master.iter()) {
                o[0] += m[0];
                o[1] += m[1];
            }
            start += n;
        }
    }

    /// Updates every unpaused acoustic voice for a mix call of `frames` frames.
    fn prepare_voices(&mut self, frames: usize) {
        let listener = self.engine.listener_frame(&self.listener, frames);
        let engine = &self.engine;
        let ctx = Context {
            design: &engine.design,
            head: &engine.head,
            env: &engine.env,
            listener: &listener,
            rate: self.config.sample_rate,
        };
        for voice in &mut self.voices {
            if voice.paused {
                continue;
            }
            if let Some(dsp) = &mut voice.dsp {
                let g = voice.options.gain * self.gains[voice.options.bus.index()];
                dsp.prepare(
                    &ctx,
                    &voice.options.spatial,
                    &voice.options.acoustics,
                    g,
                    frames,
                );
            }
        }
    }

    /// Renders one block of `n` frames of every unpaused voice into its bus and
    /// its reverb send.
    fn render_voices(
        &mut self,
        n: usize,
        buses: &mut [[[f32; 2]; BLOCK]; 4],
        shared: &mut [f32; BLOCK],
        heroes: &mut [[f32; BLOCK]; MAX_CONVOLUTION_VOICES],
    ) {
        let rate = self.config.sample_rate;
        let pinna = self.engine.env.binaural.pinna_echoes;
        for voice in &mut self.voices {
            if voice.paused {
                continue;
            }
            let bus = voice.options.bus.index();
            if voice.dsp.is_some() {
                let mut mono = [0.0f32; BLOCK];
                let produced = read_mono(voice, rate, &mut mono[..n]);
                let Some(dsp) = &mut voice.dsp else {
                    continue;
                };
                if produced < n && voice.input.finished(voice.cursor, voice.options.looped) {
                    dsp.end_input();
                }
                let send = match dsp.hero {
                    Some(slot) => Send::Hero(&mut heroes[slot][..n]),
                    None => Send::Shared(&mut shared[..n]),
                };
                dsp.render(
                    &self.engine.design,
                    &self.engine.head,
                    pinna,
                    &mono[..n],
                    &mut buses[bus][..n],
                    send,
                );
            } else {
                let volume = voice.options.gain * self.gains[bus];
                let spatial = spatial_gains(voice.options.spatial, self.listener);
                render_legacy(voice, rate, &mut buses[bus][..n], volume, spatial);
            }
        }
    }

    /// Runs the `Music`, `Effects` and `Dialogue` bus effects on one block.
    fn process_bus_effects(&mut self, n: usize, buses: &mut [[[f32; 2]; BLOCK]; 4], cursor: u64) {
        let rate = self.config.sample_rate;
        for bus in [Bus::Music, Bus::Effects, Bus::Dialogue] {
            if let Some(effect) = &mut self.effects[bus.index()] {
                effect.process(
                    &mut buses[bus.index()][..n],
                    &EffectContext {
                        sample_rate: rate,
                        bus,
                        frame_cursor: cursor,
                    },
                );
            }
        }
    }
}
