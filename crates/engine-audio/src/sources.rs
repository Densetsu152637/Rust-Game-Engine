use crate::{
    AudioControl, AudioError, Clip, PlayOptions, Result, VoiceHandle, VoiceState, allocate_handle,
};
use crate::{
    AudioDecoder, DecodeLimits, DecodedStream, StreamGeneration, StreamSnapshot,
    graph::{CompiledGraph, GraphInstance, ParameterUpdate, ProceduralStream},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Identifier of a source in [`AudioSources`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceHandle(u64);
impl SourceHandle {
    /// Numeric value of the handle.
    pub fn get(self) -> u64 {
        self.0
    }
}
/// Identifier of an event observer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObserverHandle(u64);
impl ObserverHandle {
    /// Numeric value of the handle.
    pub fn get(self) -> u64 {
        self.0
    }
}
/// Action applied to a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SourceAction {
    /// Starts or restarts the source.
    Play,
    /// Pauses the voice.
    Pause,
    /// Resumes the voice.
    Resume,
    /// Stops the voice.
    Stop,
}
/// Configuration of a file source.
#[derive(Clone, Debug)]
pub struct SourceStreamConfig {
    /// Stream queue length in frames.
    pub queue_frames: usize,
    /// Decoder resource bounds.
    pub decode_limits: DecodeLimits,
}
impl Default for SourceStreamConfig {
    fn default() -> Self {
        Self {
            queue_frames: 4096,
            decode_limits: DecodeLimits::default(),
        }
    }
}
/// Configuration of a procedural source.
#[derive(Clone, Debug)]
pub struct ProceduralSourceConfig {
    /// Stream queue length in frames.
    pub queue_frames: usize,
    /// Frames to generate; `None` runs until stopped.
    pub duration_frames: Option<u64>,
    /// Initial parameter values.
    pub parameters: BTreeMap<String, f32>,
}
impl Default for ProceduralSourceConfig {
    fn default() -> Self {
        Self {
            queue_frames: 4096,
            duration_frames: None,
            parameters: BTreeMap::new(),
        }
    }
}
enum Prepared {
    Clip(Arc<Clip>),
    File(PathBuf, SourceStreamConfig),
    Graph(Arc<CompiledGraph>, ProceduralSourceConfig),
}
enum Active {
    Clip(VoiceHandle),
    File(DecodedStream),
    Graph(ProceduralStream),
}
impl Active {
    fn failure(&self) -> Option<AudioError> {
        match self {
            Self::Clip(_) => None,
            Self::File(v) => v.failure(),
            Self::Graph(v) => v.failure(),
        }
    }
    fn voice(&self) -> VoiceHandle {
        match self {
            Self::Clip(v) => *v,
            Self::File(v) => v.voice(),
            Self::Graph(v) => v.voice(),
        }
    }
}
struct Source {
    prepared: Prepared,
    options: PlayOptions,
    active: Option<Active>,
    failure: Option<AudioError>,
}
fn stop_active(control: &AudioControl, active: &mut Option<Active>) -> Option<AudioError> {
    let mut value = active.take()?;
    control.stop(value.voice());
    let joined = match &mut value {
        Active::Clip(_) => Ok(()),
        Active::File(worker) => worker.cancel(),
        Active::Graph(worker) => worker.stop(),
    };
    // Both worker types retain queue errors through cancellation; read after joining.
    value.failure().or_else(|| joined.err())
}
fn queue_valid(frames: usize) -> Result<()> {
    if (2..=65_536).contains(&frames) {
        Ok(())
    } else {
        Err(AudioError::new(
            "audio.source.queue",
            "Queue must hold 2..=65536 frames",
        ))
    }
}
fn nonresident(options: &PlayOptions) -> Result<()> {
    if options.looped {
        Err(AudioError::new(
            "audio.source.loop",
            "Nonresident sources do not support looped playback",
        ))
    } else {
        Ok(())
    }
}
fn initial(config: &ProceduralSourceConfig) -> Vec<ParameterUpdate<'_>> {
    config
        .parameters
        .iter()
        .map(|(name, value)| ParameterUpdate {
            name,
            value: *value,
            ramp_frames: 0,
        })
        .collect()
}
struct Observer {
    event: String,
    source: SourceHandle,
    action: SourceAction,
}

/// Lifecycle controller: one voice per reusable source. Play restarts a voice.
/// Registration order defines notification order; a failed notification may
/// already have executed earlier observers. Drop releases only its own voices.
#[must_use = "dropping the controller stops its voices"]
pub struct AudioSources {
    control: AudioControl,
    owner: String,
    sources: BTreeMap<SourceHandle, Source>,
    observers: BTreeMap<ObserverHandle, Observer>,
}
impl AudioSources {
    /// Creates a controller whose voices are tagged with `owner`.
    ///
    /// # Errors
    ///
    /// `audio.play.invalid` when the owner exceeds 256 bytes.
    pub fn new(control: AudioControl, owner: impl Into<String>) -> Result<Self> {
        let owner = owner.into();
        if owner.len() > 256 {
            return Err(AudioError::new(
                "audio.play.invalid",
                "Owner exceeds 256 bytes",
            ));
        }
        Ok(Self {
            control,
            owner,
            sources: BTreeMap::new(),
            observers: BTreeMap::new(),
        })
    }
    /// Adds a resident clip source.
    ///
    /// # Errors
    ///
    /// `audio.source.limit` at 1024 sources and `audio.play.invalid` for invalid options.
    pub fn create(&mut self, clip: Arc<Clip>, options: PlayOptions) -> Result<SourceHandle> {
        self.insert(Prepared::Clip(clip), options)
    }
    fn capacity(&self) -> Result<()> {
        if self.sources.len() >= 1024 {
            Err(AudioError::new(
                "audio.source.limit",
                "Source limit reached",
            ))
        } else {
            Ok(())
        }
    }
    fn insert(&mut self, prepared: Prepared, mut options: PlayOptions) -> Result<SourceHandle> {
        self.capacity()?;
        options.owner.clone_from(&self.owner);
        options.validate()?;
        let handle = SourceHandle(allocate_handle()?);
        self.sources.insert(
            handle,
            Source {
                prepared,
                options,
                active: None,
                failure: None,
            },
        );
        Ok(handle)
    }
    /// Adds a source decoded from a file while it plays; the file is probed now.
    ///
    /// # Errors
    ///
    /// Invalid options or queue size, the source limit, and the errors of
    /// [`AudioDecoder::open`].
    pub fn create_stream(
        &mut self,
        path: impl AsRef<Path>,
        mut options: PlayOptions,
        config: SourceStreamConfig,
    ) -> Result<SourceHandle> {
        nonresident(&options)?;
        options.owner.clone_from(&self.owner);
        options.validate()?;
        self.capacity()?;
        queue_valid(config.queue_frames)?;
        let path = path.as_ref().to_owned();
        drop(AudioDecoder::open(&path, config.decode_limits)?);
        self.insert(Prepared::File(path, config), options)
    }
    /// Adds a source synthesised by a compiled graph.
    ///
    /// # Errors
    ///
    /// Invalid options, queue, duration or parameters, the source limit, and graph
    /// allocation limits.
    pub fn create_procedural(
        &mut self,
        program: Arc<CompiledGraph>,
        mut options: PlayOptions,
        config: ProceduralSourceConfig,
    ) -> Result<SourceHandle> {
        nonresident(&options)?;
        options.owner.clone_from(&self.owner);
        options.validate()?;
        self.capacity()?;
        queue_valid(config.queue_frames)?;
        let rate = self.control.lock()?.config.sample_rate;
        if config
            .duration_frames
            .is_some_and(|n| n > u64::from(rate) * 86400)
        {
            return Err(AudioError::new(
                "audio.source.duration",
                "Duration exceeds 24 hours",
            ));
        }
        if config.parameters.len() > 64 {
            return Err(AudioError::new(
                "audio.source.parameters",
                "At most 64 initial parameters",
            ));
        }
        program.validate_parameters(&initial(&config))?;
        drop(GraphInstance::new(program.clone(), rate)?);
        self.insert(Prepared::Graph(program, config), options)
    }
    /// Replaces a source's options, including those of its live voice.
    ///
    /// # Errors
    ///
    /// `audio.source.missing`, invalid options, or the errors of
    /// [`AudioControl::configure`].
    pub fn configure(&mut self, handle: SourceHandle, mut options: PlayOptions) -> Result<()> {
        let source = self.sources.get_mut(&handle).ok_or_else(missing)?;
        options.owner.clone_from(&self.owner);
        options.validate()?;
        if !matches!(source.prepared, Prepared::Clip(_)) {
            nonresident(&options)?;
        }
        if let Some(active) = &source.active {
            self.control.configure(active.voice(), options.clone())?;
        }
        source.options = options;
        Ok(())
    }
    /// Applies a lifecycle action.
    ///
    /// # Errors
    ///
    /// `audio.source.missing`, and the errors of starting, pausing or resuming the voice.
    pub fn control(&mut self, handle: SourceHandle, action: SourceAction) -> Result<()> {
        let source = self.sources.get_mut(&handle).ok_or_else(missing)?;
        match action {
            SourceAction::Play => {
                let _ = stop_active(&self.control, &mut source.active);
                source.failure = None;
                source.active = Some(match &source.prepared {
                    Prepared::Clip(clip) => {
                        Active::Clip(self.control.play(clip.clone(), source.options.clone())?)
                    }
                    Prepared::File(path, config) => Active::File(DecodedStream::spawn(
                        AudioDecoder::open(path, config.decode_limits)?,
                        self.control.clone(),
                        source.options.clone(),
                        config.queue_frames,
                    )?),
                    Prepared::Graph(program, config) => {
                        Active::Graph(ProceduralStream::spawn_with_parameters(
                            program.clone(),
                            self.control.clone(),
                            source.options.clone(),
                            config.queue_frames,
                            config.duration_frames,
                            &initial(config),
                        )?)
                    }
                });
            }
            SourceAction::Pause => {
                if let Some(active) = &source.active {
                    self.control.pause(active.voice());
                }
            }
            SourceAction::Resume => {
                if let Some(active) = &source.active {
                    self.control.resume(active.voice());
                }
            }
            SourceAction::Stop => {
                source.failure = stop_active(&self.control, &mut source.active)
                    .or_else(|| source.failure.take());
            }
        }
        Ok(())
    }
    /// Removes a source and stops its voice; returns whether it existed.
    pub fn remove(&mut self, handle: SourceHandle) -> bool {
        if let Some(mut source) = self.sources.remove(&handle) {
            let _ = stop_active(&self.control, &mut source.active);
            self.observers
                .retain(|_, observer| observer.source != handle);
            true
        } else {
            false
        }
    }
    /// Playback state of a source's voice.
    pub fn state(&self, handle: SourceHandle) -> VoiceState {
        self.sources
            .get(&handle)
            .and_then(|s| s.active.as_ref().map(Active::voice))
            .map_or(VoiceState::Stopped, |v| self.control.voice_state(v))
    }
    /// Whether the source exists.
    pub fn contains(&self, handle: SourceHandle) -> bool {
        self.sources.contains_key(&handle)
    }
    /// Options of a source.
    pub fn options(&self, handle: SourceHandle) -> Option<&PlayOptions> {
        self.sources.get(&handle).map(|s| &s.options)
    }
    /// Live voice of a source.
    pub fn voice(&self, handle: SourceHandle) -> Option<VoiceHandle> {
        self.sources
            .get(&handle)
            .and_then(|s| s.active.as_ref().map(Active::voice))
    }
    /// Reclaims finished producer threads outside the callback, preserving reusable handles/observers.
    pub fn refresh(&mut self) {
        for source in self.sources.values_mut() {
            if source
                .active
                .as_ref()
                .is_some_and(|a| self.control.voice_state(a.voice()) == VoiceState::Stopped)
            {
                source.failure = stop_active(&self.control, &mut source.active)
                    .or_else(|| source.failure.take());
            }
        }
    }
    /// Last failure of a source.
    pub fn failure(&self, handle: SourceHandle) -> Option<AudioError> {
        self.sources.get(&handle).and_then(|s| {
            s.failure
                .clone()
                .or_else(|| s.active.as_ref().and_then(Active::failure))
        })
    }
    /// Snapshot of a streamed source; `None` for an unknown source or one without a
    /// streamed voice.
    ///
    /// # Errors
    ///
    /// `audio.state.poisoned` or `audio.stream.poisoned` when a lock is poisoned.
    pub fn stream_snapshot(&self, handle: SourceHandle) -> Result<Option<StreamSnapshot>> {
        match self.voice(handle) {
            Some(voice) => self.control.stream_snapshot(voice),
            None => Ok(None),
        }
    }
    /// Seeks an active decoded source, or restarts a procedural one at frame zero.
    ///
    /// # Errors
    ///
    /// `audio.source.missing`, `audio.source.seek` when the source cannot seek, and the
    /// errors of the worker.
    pub fn seek(&mut self, handle: SourceHandle, frame: u64) -> Result<StreamGeneration> {
        let source = self.sources.get_mut(&handle).ok_or_else(missing)?;
        match (&source.prepared, &mut source.active) {
            (_, Some(Active::File(worker))) => worker.seek(frame),
            (Prepared::Graph(_, config), Some(Active::Graph(worker))) if frame == 0 => {
                worker.reset_with_parameters(&initial(config))
            }
            _ => Err(AudioError::new(
                "audio.source.seek",
                "Seek requires an active decoded source, or frame zero for a procedural source",
            )),
        }
    }
    /// Applies parameters to a procedural source and keeps them for later plays.
    ///
    /// # Errors
    ///
    /// `audio.source.missing`, `audio.source.parameters` for another source kind, and the
    /// errors of the parameter batch.
    pub fn set_parameters(
        &mut self,
        handle: SourceHandle,
        values: &[ParameterUpdate<'_>],
    ) -> Result<()> {
        self.refresh();
        let source = self.sources.get_mut(&handle).ok_or_else(missing)?;
        let Prepared::Graph(program, config) = &mut source.prepared else {
            return Err(AudioError::new(
                "audio.source.parameters",
                "Source is not procedural",
            ));
        };
        program.validate_parameters(values)?;
        if let Some(Active::Graph(worker)) = &source.active {
            worker.set_parameters(values)?;
        }
        for value in values {
            config.parameters.insert(value.name.into(), value.value);
        }
        Ok(())
    }
    /// Registers `action` to run when `event` is notified.
    ///
    /// # Errors
    ///
    /// `audio.observer.invalid` for a bad event name, `audio.source.missing`, or
    /// `audio.observer.limit`.
    pub fn observe(
        &mut self,
        event: impl Into<String>,
        source: SourceHandle,
        action: SourceAction,
    ) -> Result<ObserverHandle> {
        let event = event.into();
        validate_event(&event)?;
        if !self.contains(source) {
            return Err(missing());
        }
        if self.observers.len() >= 1024 {
            return Err(AudioError::new(
                "audio.observer.limit",
                "Observer limit reached",
            ));
        }
        let handle = ObserverHandle(allocate_handle()?);
        self.observers.insert(
            handle,
            Observer {
                event,
                source,
                action,
            },
        );
        Ok(handle)
    }
    /// Removes an observer; returns whether it existed.
    pub fn unobserve(&mut self, handle: ObserverHandle) -> bool {
        self.observers.remove(&handle).is_some()
    }
    /// Unknown valid events are a successful no-op. Processing stops at the
    /// first failed action and keeps earlier effects; this is not a transaction.
    ///
    /// # Errors
    ///
    /// `audio.observer.invalid` for a bad event name, and the errors of the actions.
    pub fn notify(&mut self, event: &str) -> Result<usize> {
        validate_event(event)?;
        // Actions modify source state only; observers stay in registration order.
        let actions: Vec<_> = self
            .observers
            .values()
            .filter(|o| o.event == event)
            .map(|o| (o.source, o.action))
            .collect();
        let mut count = 0;
        for (source, action) in actions {
            self.control(source, action)?;
            count += 1;
        }
        Ok(count)
    }
    /// Stops every voice and removes all sources and observers.
    pub fn clear(&mut self) {
        for source in self.sources.values_mut() {
            let _ = stop_active(&self.control, &mut source.active);
        }
        self.sources.clear();
        self.observers.clear();
    }
}
impl Drop for AudioSources {
    fn drop(&mut self) {
        self.clear();
    }
}
fn missing() -> AudioError {
    AudioError::new("audio.source.missing", "Unknown source")
}
fn validate_event(event: &str) -> Result<()> {
    if event.is_empty() || event.len() > 512 || event.contains('\0') {
        return Err(AudioError::new(
            "audio.observer.invalid",
            "Event must contain 1-512 bytes and no NUL",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod failure_race_tests {
    use super::*;
    use std::{
        sync::{
            atomic::Ordering,
            mpsc::{self, SyncSender},
        },
        thread,
        time::{Duration, Instant},
    };
    struct Resume(Option<SyncSender<()>>);
    impl Resume {
        fn release(mut self) {
            if let Some(sender) = self.0.take() {
                let _ = sender.send(());
            }
        }
    }
    impl Drop for Resume {
        fn drop(&mut self) {
            if let Some(sender) = self.0.take() {
                let _ = sender.try_send(());
            }
        }
    }
    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    #[test]
    fn refresh_retains_decoder_and_dsp_errors_published_before_worker_status() {
        for decoded in [false, true] {
            let mut engine = crate::AudioEngine::offline(crate::AudioConfig {
                sample_rate: if decoded { 44100 } else { 8000 },
                max_voices: 1,
            })
            .unwrap();
            let control = engine.control();
            let mut sources = AudioSources::new(control.clone(), "race").unwrap();
            let fixture = Fixture(std::env::temp_dir().join(format!(
                "audio-failure-race-{}-{}.mp3",
                std::process::id(),
                allocate_handle().unwrap()
            )));
            let source = if decoded {
                let bytes = include_bytes!("../tests/fixtures/tone.mp3");
                std::fs::write(&fixture.0, &bytes[..bytes.len() - 20]).unwrap();
                sources
                    .create_stream(
                        &fixture.0,
                        PlayOptions::default(),
                        SourceStreamConfig {
                            // Larger than the whole fixture (< 9k frames), so the decoder
                            // reaches the truncation error without any mixer drain; a tiny
                            // queue made the barrier depend on mixer-loop pacing and
                            // exceeded the deadline on single-core or coarse-timer hosts.
                            queue_frames: 16_384,
                            ..Default::default()
                        },
                    )
                    .unwrap()
            } else {
                let document=engine_graph::GraphDocument::from_json(br#"{"version":1,"kind":"audio","nodes":[{"id":"osc","node_type":"oscillator","params":{"frequency":4000}},{"id":"out","node_type":"output"}],"edges":[{"from":{"node":"osc","port":"signal"},"to":{"node":"out","port":"left"}},{"from":{"node":"osc","port":"signal"},"to":{"node":"out","port":"right"}}]}"#).unwrap();
                sources
                    .create_procedural(
                        crate::graph::compile(&document).unwrap(),
                        PlayOptions::default(),
                        ProceduralSourceConfig::default(),
                    )
                    .unwrap()
            };
            let (published, resume) = crate::stream::pause_next_stream_failure();
            sources.control(source, SourceAction::Play).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match published.try_recv() {
                    Ok(()) => break,
                    Err(mpsc::TryRecvError::Empty) => {
                        assert!(
                            Instant::now() < deadline,
                            "producer never reached failure publication barrier"
                        );
                        engine.mix(&mut [0.; 64]).unwrap();
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => panic!("failure barrier disconnected: {e}"),
                }
            }
            // The queue is failed, but neither worker has published Failed status yet.
            let cancellation = match sources.sources[&source].active.as_ref().unwrap() {
                Active::File(worker) => {
                    assert!(worker.status().unwrap().error.is_none());
                    worker.cancellation()
                }
                Active::Graph(worker) => {
                    assert!(worker.status().unwrap().error.is_none());
                    worker.cancellation()
                }
                Active::Clip(_) => unreachable!(),
            };
            engine.mix(&mut [0.; 64]).unwrap();
            assert_eq!(control.voice_count(), 0);
            thread::scope(|scope| {
                // Release on unwind as well, so a failed assertion cannot deadlock join.
                let resume = Resume(Some(resume));
                let refresh = scope.spawn(move || {
                    sources.refresh();
                    sources
                });
                let deadline = Instant::now() + Duration::from_secs(3);
                while !cancellation.load(Ordering::Acquire) {
                    assert!(
                        Instant::now() < deadline,
                        "refresh did not cancel/join the producer"
                    );
                    thread::sleep(Duration::from_millis(1));
                }
                assert!(
                    !refresh.is_finished(),
                    "producer must still be paused before status publication"
                );
                // Joining is in refresh, never in the mixer callback path.
                engine.mix(&mut [0.; 64]).unwrap();
                assert!(!refresh.is_finished());
                resume.release();
                let sources = refresh.join().unwrap();
                assert!(sources.voice(source).is_none());
                assert_eq!(
                    sources.failure(source).unwrap().code(),
                    if decoded {
                        "audio.decode.truncated"
                    } else {
                        "audio.graph.frequency"
                    }
                );
            });
        }
    }
}
