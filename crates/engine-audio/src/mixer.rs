mod control;
mod general;
mod legacy;

pub use control::AudioControl;

use crate::acoustic::{AcousticConsumer, AcousticFrame, DspEffect, ReverbParams};
use crate::dsp::{render::AcousticEngine, voice::VoiceDsp};
use crate::stream::StreamPlayback;
use crate::{AudioConfig, AudioError, Clip, Listener, PlayOptions, Result};
use legacy::{render_legacy, spatial_gains};
use std::sync::Arc;

enum VoiceInput {
    Clip(Arc<Clip>),
    Stream(StreamPlayback),
}
impl VoiceInput {
    fn finished(&self, cursor: f64, looped: bool) -> bool {
        match self {
            Self::Clip(c) => !looped && cursor >= c.frames() as f64,
            Self::Stream(s) => s.ended(),
        }
    }
}

/// Identifier of one voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VoiceHandle(pub(crate) u64);
impl VoiceHandle {
    /// Numeric value of the handle.
    pub fn get(self) -> u64 {
        self.0
    }
}
/// Playback state of a voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum VoiceState {
    /// Finished, stopped or unknown.
    Stopped,
    /// Playing.
    Playing,
    /// Paused.
    Paused,
}
/// Cursor is measured in source PCM frames (possibly fractional after resampling).
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceSnapshot {
    /// Playback state.
    pub state: VoiceState,
    /// Position in source frames.
    pub cursor: f64,
    /// Options in force.
    pub options: PlayOptions,
}
pub(crate) struct Voice {
    pub(crate) handle: VoiceHandle,
    input: VoiceInput,
    options: PlayOptions,
    cursor: f64,
    paused: bool,
    /// Acoustic DSP state; `None` renders through the legacy path.
    pub(crate) dsp: Option<Box<VoiceDsp>>,
    /// Acoustics were requested but the voice cap was reached (counted once).
    capped: bool,
}
pub(crate) struct Mixer {
    pub(crate) config: AudioConfig,
    pub(crate) voices: Vec<Voice>,
    gains: [f32; 4],
    pub(crate) listener: Listener,
    pub(crate) running: bool,
    pub(crate) failure: Option<AudioError>,
    effects: [Option<Box<dyn DspEffect>>; 4],
    acoustic: Option<AcousticConsumer>,
    engine: AcousticEngine,
    /// DSP states retired by the audio thread, freed by the next control call.
    retired: Vec<Box<VoiceDsp>>,
    frame_cursor: u64,
    /// A device callback mixes; it must never wait on a stream producer.
    pub(crate) realtime: bool,
}
impl Mixer {
    pub(crate) fn new(config: AudioConfig) -> Self {
        Self {
            config,
            voices: Vec::with_capacity(config.max_voices),
            gains: [1.0; 4],
            listener: Listener::default(),
            running: true,
            failure: None,
            effects: [None, None, None, None],
            acoustic: None,
            engine: AcousticEngine::new(config.sample_rate),
            retired: Vec::with_capacity(config.max_voices),
            frame_cursor: 0,
            realtime: false,
        }
    }
    pub(crate) fn ready(&self) -> Result<()> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        if !self.running {
            return Err(AudioError::new(
                "audio.not_initialized",
                "Audio engine has shut down",
            ));
        }
        Ok(())
    }
    pub(crate) fn fail(&mut self, message: impl Into<String>) {
        self.failure
            .get_or_insert_with(|| AudioError::new("audio.device.failed", message));
        // May run in the callback: park DSP boxes instead of freeing them here.
        for voice in &mut self.voices {
            if let Some(dsp) = voice.dsp.take()
                && self.retired.len() < self.retired.capacity()
            {
                self.retired.push(dsp);
            }
        }
        self.voices.clear();
        self.listener = Listener::default();
    }

    /// Control thread: (re)builds or drops acoustic state for `options`.
    /// Returns the state and whether the request is held back by the cap.
    fn attach_dsp(
        &mut self,
        options: &PlayOptions,
        existing: Option<Box<VoiceDsp>>,
        was_capped: bool,
    ) -> (Option<Box<VoiceDsp>>, bool) {
        if !(options.acoustics.enabled && options.spatial.enabled) {
            return (None, false);
        }
        let rate = self.config.sample_rate;
        if let Some(dsp) = existing
            && dsp.built_for(rate, options.acoustics.max_delay_s)
        {
            return (Some(dsp), false);
        }
        let in_use = self.voices.iter().filter(|v| v.dsp.is_some()).count();
        if in_use >= self.engine.max_voices {
            if !was_capped {
                self.engine.stats.over_cap_fallbacks += 1;
            }
            return (None, true);
        }
        let dsp = VoiceDsp::new(rate, options.acoustics.max_delay_s, &self.engine.head);
        (Some(dsp), false)
    }

    /// Re-applies the active frame after a control-side change.
    fn reapply_frame(&mut self) {
        let empty = empty_frame();
        let active = self.acoustic.as_ref().map_or(&empty, |c| c.active());
        self.engine.apply_frame(&mut self.voices, active, false);
    }

    pub(crate) fn mix(&mut self, output: &mut [f32]) {
        output.fill(0.0);
        let mut adopted = false;
        if !self.engine.busy()
            && let Some(acoustic) = &mut self.acoustic
        {
            // Adopt the newest published parameters; never waits for the writer.
            adopted = acoustic.poll();
        }
        if !self.running || self.failure.is_some() {
            return;
        }
        if adopted && let Some(acoustic) = &self.acoustic {
            self.engine
                .apply_frame(&mut self.voices, acoustic.active(), true);
        }
        let general = self.effects.iter().any(Option::is_some)
            || self.voices.iter().any(|v| v.dsp.is_some())
            || !self.engine.late_idle();
        let rate = self.config.sample_rate;
        if general {
            self.mix_general(output);
        } else {
            // Legacy summation path, unchanged: bit-identical output.
            for voice in &mut self.voices {
                if voice.paused {
                    continue;
                }
                let volume =
                    voice.options.gain * self.gains[0] * self.gains[voice.options.bus.index()];
                let spatial = spatial_gains(voice.options.spatial, self.listener);
                render_legacy(voice, rate, output.as_chunks_mut::<2>().0, volume, spatial);
            }
        }
        let retired = &mut self.retired;
        self.voices.retain_mut(|v| {
            let finished = v.input.finished(v.cursor, v.options.looped);
            let alive = !finished || v.dsp.as_ref().is_some_and(|d| !d.drained());
            if !alive
                && let Some(dsp) = v.dsp.take()
                && retired.len() < retired.capacity()
            {
                retired.push(dsp);
            }
            alive
        });
        for sample in output.iter_mut() {
            *sample = sample.clamp(-1.0, 1.0);
        }
        self.frame_cursor += (output.len() / 2) as u64;
    }
}

/// A dry frame that owns no heap memory (safe to build and drop on the audio thread).
fn empty_frame() -> AcousticFrame {
    AcousticFrame {
        sequence: 0,
        voices: Vec::new(),
        reverb: ReverbParams::default(),
        listener_kernel: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioEngine, AudioSources, Bus, SourceAction};

    #[test]
    fn backend_failure_is_sticky_rejects_play_and_cleans_owned_voices() {
        let mut engine = AudioEngine::offline(AudioConfig::default()).unwrap();
        let control = engine.control();
        let mut sources = AudioSources::new(control.clone(), "scene").unwrap();
        let source = sources
            .create(
                Clip::new(48_000, 1, vec![0.5]).unwrap(),
                PlayOptions {
                    looped: true,
                    ..Default::default()
                },
            )
            .unwrap();
        sources.control(source, SourceAction::Play).unwrap();
        control
            .set_listener(Listener {
                position: [3.0, 0.0, 0.0],
                ..Default::default()
            })
            .unwrap();
        // Exercise the exact failure transition used by CPAL's error callback.
        control.lock().unwrap().fail("device disconnected");
        control.lock().unwrap().fail("later diagnostic");
        assert_eq!(
            engine.device_error().unwrap().message(),
            "device disconnected"
        );
        assert_eq!(control.voice_count(), 0);
        assert_eq!(control.listener().unwrap(), Listener::default());
        assert_eq!(sources.state(source), VoiceState::Stopped);
        assert_eq!(
            sources
                .control(source, SourceAction::Play)
                .unwrap_err()
                .code(),
            "audio.device.failed"
        );
        assert!(sources.voice(source).is_none());
        assert_eq!(
            engine.mix(&mut [1.0; 2]).unwrap_err().code(),
            "audio.device.failed"
        );
        engine.shutdown();
        assert_eq!(
            engine.device_error().unwrap().message(),
            "device disconnected"
        );
    }

    #[test]
    fn retired_dsp_is_parked_until_a_control_call() {
        let mut engine = AudioEngine::offline(AudioConfig::default()).unwrap();
        let control = engine.control();
        let mut options = PlayOptions::default();
        options.spatial.enabled = true;
        options.acoustics.enabled = true;
        options.acoustics.propagation_delay = false;
        control
            .play(Clip::new(48_000, 1, vec![0.5; 64]).unwrap(), options)
            .unwrap();
        let mut out = vec![0.0; 4096];
        for _ in 0..4 {
            engine.mix(&mut out).unwrap();
        }
        assert_eq!(control.voice_count(), 0, "drained one-shot retires");
        assert_eq!(control.lock().unwrap().retired.len(), 1);
        control.set_bus_gain(Bus::Music, 1.0).unwrap();
        assert!(control.lock().unwrap().retired.is_empty());
    }
}
