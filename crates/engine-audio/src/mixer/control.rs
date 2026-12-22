//! Control-thread operations on the shared mixer.

use super::{Mixer, Voice, VoiceHandle, VoiceInput, VoiceSnapshot, VoiceState};
use crate::acoustic::{
    AcousticConsumer, AcousticMixStats, AcousticPublisher, DspEffect, MAX_ACOUSTIC_VOICES,
    MixerEnvironment, channel,
};
use crate::stream::{StreamConfig, StreamGeneration, StreamPlayback, StreamSnapshot, StreamWriter};
use crate::{AudioError, Bus, Clip, Listener, PlayOptions, Result, allocate_handle, gain};
use std::sync::{Arc, Mutex, MutexGuard};

/// Thread-safe controls. All full configurations validate before taking effect;
/// source cursor and paused state survive reconfiguration.
#[derive(Clone)]
pub struct AudioControl {
    pub(crate) inner: Arc<Mutex<Mixer>>,
}
impl AudioControl {
    /// Locks the mixer from the audio path (never frees retired DSP state).
    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Mixer>> {
        self.inner
            .lock()
            .map_err(|_| AudioError::new("audio.state.poisoned", "Audio state lock was poisoned"))
    }
    /// Locks the mixer from a control call and frees DSP state retired by the
    /// audio thread, so it is never freed inside the callback.
    fn control(&self) -> Result<MutexGuard<'_, Mixer>> {
        let mut mixer = self.lock()?;
        mixer.retired.clear();
        Ok(mixer)
    }
    /// Starts playing a resident clip.
    ///
    /// # Errors
    ///
    /// `audio.play.invalid` for invalid options, `audio.voice.limit` at the voice limit, and
    /// the errors of a shut down or failed engine.
    pub fn play(&self, clip: Arc<Clip>, mut options: PlayOptions) -> Result<VoiceHandle> {
        options.validate()?;
        options.gain = gain(options.gain);
        let mut mixer = self.control()?;
        mixer.ready()?;
        if mixer.voices.len() >= mixer.config.max_voices {
            return Err(AudioError::new(
                "audio.voice.limit",
                "Concurrent voice limit reached",
            ));
        }
        let handle = VoiceHandle(allocate_handle()?);
        let (dsp, capped) = mixer.attach_dsp(&options, None, false);
        let acoustic = dsp.is_some();
        mixer.voices.push(Voice {
            handle,
            input: VoiceInput::Clip(clip),
            options,
            cursor: 0.0,
            paused: false,
            dsp,
            capped,
        });
        if acoustic {
            // Parameters already published for this handle apply immediately.
            mixer.reapply_frame();
        }
        Ok(handle)
    }
    /// Starts a bounded PCM queue. All producer work runs outside the audio callback.
    ///
    /// # Errors
    ///
    /// Invalid stream or play options, `audio.stream.loop`, `audio.voice.limit`, and the
    /// errors of a shut down or failed engine.
    pub fn play_stream(
        &self,
        config: StreamConfig,
        mut options: PlayOptions,
    ) -> Result<(VoiceHandle, StreamWriter)> {
        options.validate()?;
        if options.looped {
            return Err(AudioError::new(
                "audio.stream.loop",
                "Stream loops require producer seek/replay",
            ));
        }
        options.gain = gain(options.gain);
        let mut mixer = self.control()?;
        mixer.ready()?;
        if mixer.voices.len() >= mixer.config.max_voices {
            return Err(AudioError::new(
                "audio.voice.limit",
                "Concurrent voice limit reached",
            ));
        }
        let (mut stream, writer) = StreamPlayback::new(config)?;
        stream.set_blocking(!mixer.realtime);
        let handle = VoiceHandle(allocate_handle()?);
        let (dsp, capped) = mixer.attach_dsp(&options, None, false);
        let acoustic = dsp.is_some();
        mixer.voices.push(Voice {
            handle,
            input: VoiceInput::Stream(stream),
            options,
            cursor: 0.,
            paused: false,
            dsp,
            capped,
        });
        if acoustic {
            mixer.reapply_frame();
        }
        Ok((handle, writer))
    }
    /// Snapshot of a streamed voice; `None` for other or unknown voices.
    ///
    /// # Errors
    ///
    /// `audio.state.poisoned` or `audio.stream.poisoned` when a lock is poisoned.
    pub fn stream_snapshot(&self, handle: VoiceHandle) -> Result<Option<StreamSnapshot>> {
        let m = self.lock()?;
        match m
            .voices
            .iter()
            .find(|v| v.handle == handle)
            .map(|v| &v.input)
        {
            Some(VoiceInput::Stream(s)) => s.snapshot().map(Some),
            _ => Ok(None),
        }
    }
    /// Invalidates buffered PCM and old producer work; decoding must resume at `source_frame`.
    ///
    /// # Errors
    ///
    /// `audio.stream.unknown`, `audio.stream.seek` or `audio.stream.generation`, and the
    /// errors of a shut down or failed engine.
    pub fn seek_stream(&self, handle: VoiceHandle, source_frame: u64) -> Result<StreamGeneration> {
        let mut m = self.control()?;
        m.ready()?;
        let index = m
            .voices
            .iter()
            .position(|v| v.handle == handle)
            .ok_or_else(|| AudioError::new("audio.stream.unknown", "Unknown stream voice"))?;
        let VoiceInput::Stream(s) = &mut m.voices[index].input else {
            return Err(AudioError::new(
                "audio.stream.unknown",
                "Voice is not streamed",
            ));
        };
        let generation = s.seek(source_frame)?;
        // Recreate delay/filter state on the control thread so pre-seek audio cannot leak.
        let options = m.voices[index].options.clone();
        let old = m.voices[index].dsp.take();
        drop(old);
        let (dsp, capped) = m.attach_dsp(&options, None, false);
        m.voices[index].dsp = dsp;
        m.voices[index].capped = capped;
        m.reapply_frame();
        Ok(generation)
    }
    /// Stops a voice; returns whether it existed.
    pub fn stop(&self, handle: VoiceHandle) -> bool {
        self.control().is_ok_and(|mut m| {
            let len = m.voices.len();
            m.voices.retain(|v| v.handle != handle);
            len != m.voices.len()
        })
    }
    /// Pauses a voice; returns whether it exists.
    pub fn pause(&self, handle: VoiceHandle) -> bool {
        self.set_paused(handle, true)
    }
    /// Resumes a paused voice; returns whether it exists.
    pub fn resume(&self, handle: VoiceHandle) -> bool {
        self.set_paused(handle, false)
    }
    fn set_paused(&self, handle: VoiceHandle, paused: bool) -> bool {
        self.control().is_ok_and(|mut m| {
            m.voices
                .iter_mut()
                .find(|v| v.handle == handle)
                .is_some_and(|v| {
                    v.paused = paused;
                    if let VoiceInput::Stream(s) = &v.input {
                        s.pause(paused);
                    }
                    true
                })
        })
    }
    /// Sets a voice's gain; returns whether it exists.
    pub fn set_gain(&self, handle: VoiceHandle, value: f32) -> bool {
        self.control().is_ok_and(|mut m| {
            m.voices
                .iter_mut()
                .find(|v| v.handle == handle)
                .is_some_and(|v| {
                    v.options.gain = gain(value);
                    true
                })
        })
    }
    /// Replaces a voice's options; returns `false` for an unknown voice.
    ///
    /// # Errors
    ///
    /// `audio.play.invalid` for invalid options, `audio.stream.loop` when looping a stream,
    /// and the errors of a shut down or failed engine.
    pub fn configure(&self, handle: VoiceHandle, mut options: PlayOptions) -> Result<bool> {
        options.validate()?;
        options.gain = gain(options.gain);
        let mut m = self.control()?;
        m.ready()?;
        let Some(index) = m.voices.iter().position(|v| v.handle == handle) else {
            return Ok(false);
        };
        if options.looped && matches!(m.voices[index].input, VoiceInput::Stream(_)) {
            return Err(AudioError::new(
                "audio.stream.loop",
                "Stream loops require producer seek/replay",
            ));
        }
        let existing = m.voices[index].dsp.take();
        let had = existing.is_some();
        let was_capped = m.voices[index].capped;
        let (dsp, capped) = m.attach_dsp(&options, existing, was_capped);
        let fresh = dsp.as_ref().is_some_and(|d| !had || !d.started());
        let voice = &mut m.voices[index];
        voice.dsp = dsp;
        voice.capped = capped;
        voice.options = options;
        if fresh {
            m.reapply_frame();
        }
        Ok(true)
    }
    /// Moves the listener.
    ///
    /// # Errors
    ///
    /// `audio.listener.invalid` for unusable vectors, and the errors of a shut down or failed
    /// engine.
    pub fn set_listener(&self, listener: Listener) -> Result<()> {
        listener.validate()?;
        let mut m = self.control()?;
        m.ready()?;
        m.listener = listener;
        Ok(())
    }
    /// Restores the default listener.
    ///
    /// # Errors
    ///
    /// The errors of a shut down or failed engine.
    pub fn reset_listener(&self) -> Result<()> {
        self.set_listener(Listener::default())
    }
    /// Returns the current listener.
    ///
    /// # Errors
    ///
    /// `audio.state.poisoned` when the mixer lock is poisoned.
    pub fn listener(&self) -> Result<Listener> {
        Ok(self.lock()?.listener)
    }
    /// State of a voice; `Stopped` for unknown voices.
    pub fn voice_state(&self, handle: VoiceHandle) -> VoiceState {
        self.voice(handle).map_or(VoiceState::Stopped, |v| v.state)
    }
    /// Snapshot of a live voice.
    pub fn voice(&self, handle: VoiceHandle) -> Option<VoiceSnapshot> {
        self.lock()
            .ok()?
            .voices
            .iter()
            .find(|v| v.handle == handle)
            .map(|v| VoiceSnapshot {
                state: if v.paused {
                    VoiceState::Paused
                } else {
                    VoiceState::Playing
                },
                cursor: match &v.input {
                    VoiceInput::Clip(_) => v.cursor,
                    VoiceInput::Stream(s) => s.snapshot().map_or(v.cursor, |s| s.source_frame),
                },
                options: v.options.clone(),
            })
    }
    /// Number of playing or paused voices.
    pub fn voice_count(&self) -> usize {
        self.lock().map_or(0, |m| m.voices.len())
    }
    /// Stops every voice of `owner`.
    pub fn stop_owner(&self, owner: &str) {
        if let Ok(mut mixer) = self.control() {
            mixer.voices.retain(|v| v.options.owner != owner);
        }
    }
    /// Stops every voice.
    pub fn stop_all(&self) {
        if let Ok(mut mixer) = self.control() {
            mixer.voices.clear();
        }
    }
    /// Sets a bus gain, clamped to `0..=1`.
    ///
    /// # Errors
    ///
    /// The errors of a shut down or failed engine.
    pub fn set_bus_gain(&self, bus: Bus, value: f32) -> Result<()> {
        let mut m = self.control()?;
        m.ready()?;
        m.gains[bus.index()] = gain(value);
        Ok(())
    }
    /// Sets the mixer-wide acoustic environment after validating it. Selecting
    /// `ReverbRenderer::Convolution` allocates the convolution state here.
    ///
    /// # Errors
    ///
    /// `audio.environment.invalid`, and the errors of a shut down or failed engine.
    pub fn set_environment(&self, environment: MixerEnvironment) -> Result<()> {
        environment.validate()?;
        let mut m = self.control()?;
        m.ready()?;
        let released = m.engine.set_environment(environment);
        m.reapply_frame();
        drop(m);
        drop(released);
        Ok(())
    }
    /// Returns the acoustic environment.
    ///
    /// # Errors
    ///
    /// `audio.state.poisoned` when the mixer lock is poisoned.
    pub fn environment(&self) -> Result<MixerEnvironment> {
        Ok(self.lock()?.engine.env)
    }
    /// Installs or removes a bus effect and returns the previous one, which the
    /// caller drops so the audio thread never frees it. A new effect is `reset`
    /// before it is installed. `process` receives blocks of at most 256 frames;
    /// bus effects see that bus after voice and bus gains, and the `Master`
    /// effect sees the sum of all buses plus the late reverb after master gain.
    ///
    /// # Errors
    ///
    /// The errors of a shut down or failed engine.
    pub fn set_bus_effect(
        &self,
        bus: Bus,
        mut effect: Option<Box<dyn DspEffect>>,
    ) -> Result<Option<Box<dyn DspEffect>>> {
        if let Some(effect) = &mut effect {
            effect.reset();
        }
        let mut m = self.control()?;
        m.ready()?;
        Ok(std::mem::replace(&mut m.effects[bus.index()], effect))
    }
    /// Returns the parameter writer. Only one can exist at a time: a second call
    /// fails while the first is alive and succeeds again once it is dropped.
    ///
    /// # Errors
    ///
    /// `audio.acoustic.publisher_taken` while a publisher exists, and the errors of a shut
    /// down or failed engine.
    pub fn acoustic_publisher(&self) -> Result<AcousticPublisher> {
        let mut m = self.control()?;
        m.ready()?;
        if m.acoustic
            .as_ref()
            .is_some_and(AcousticConsumer::writer_alive)
        {
            return Err(AudioError::new(
                "audio.acoustic.publisher_taken",
                "The acoustic publisher was already obtained",
            ));
        }
        let (publisher, consumer) = channel();
        let previous = m.acoustic.replace(consumer);
        m.engine.enable_reverb();
        m.reapply_frame();
        drop(m);
        drop(previous);
        Ok(publisher)
    }
    /// Returns a bus gain.
    ///
    /// # Errors
    ///
    /// `audio.state.poisoned` when the mixer lock is poisoned.
    pub fn bus_gain(&self, bus: Bus) -> Result<f32> {
        Ok(self.lock()?.gains[bus.index()])
    }
    /// Caps voices rendered through the acoustic path (0..=256, default 32).
    /// Applies to later `play`/`configure` calls; voices over the cap use the
    /// legacy path and are counted in `AcousticMixStats::over_cap_fallbacks`.
    ///
    /// # Errors
    ///
    /// `audio.options.invalid` above 256, or `audio.state.poisoned`.
    pub fn set_max_acoustic_voices(&self, limit: usize) -> Result<()> {
        if limit > MAX_ACOUSTIC_VOICES {
            return Err(AudioError::new(
                "audio.options.invalid",
                "Acoustic voice limit must be 0-256",
            ));
        }
        self.control()?.engine.max_voices = limit;
        Ok(())
    }
    /// Mixer-side acoustic counters.
    ///
    /// # Errors
    ///
    /// `audio.state.poisoned` when the mixer lock is poisoned.
    pub fn acoustic_stats(&self) -> Result<AcousticMixStats> {
        let m = self.lock()?;
        Ok(AcousticMixStats {
            acoustic_voices: m.voices.iter().filter(|v| v.dsp.is_some()).count() as u32,
            ..m.engine.stats
        })
    }
}
