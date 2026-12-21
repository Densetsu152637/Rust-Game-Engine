use super::{
    CompiledGraph, GraphInstance, MAX_PARAMETERS, ParameterUpdate,
    runtime::{Change, error, updates},
};
use crate::{
    AudioControl, AudioError, PlayOptions, Result, StreamConfig, StreamGeneration,
    VoiceHandle,
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};
mod worker;
use worker::Producer;
/// State of a procedural voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProceduralState {
    /// Rendering and queueing PCM.
    Running,
    /// Waiting for queue space.
    Backpressure,
    /// The requested duration was delivered.
    Finished,
    /// Rendering or queueing failed.
    Failed,
    /// Stopped.
    Stopped,
}
/// Snapshot of a procedural voice.
#[derive(Clone, Debug)]
pub struct ProceduralStatus {
    /// Current stream generation.
    pub generation: StreamGeneration,
    /// Current state.
    pub state: ProceduralState,
    /// Frames rendered in this generation.
    pub generated_frames: u64,
    /// Failure, when `state` is `Failed`.
    pub error: Option<AudioError>,
}
struct Commands {
    changes: [Option<Change>; MAX_PARAMETERS],
    reset: Option<StreamGeneration>,
    finish: bool,
}
/// Owns a producer thread and normal streamed voice. Dropping it stops and joins both.
#[must_use = "dropping the stream stops playback"]
pub struct ProceduralStream {
    observer: crate::stream::StreamObserver,
    program: Arc<CompiledGraph>,
    control: AudioControl,
    voice: VoiceHandle,
    commands: Arc<Mutex<Commands>>,
    status: Arc<Mutex<ProceduralStatus>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl ProceduralStream {
    /// Starts a procedural voice with the graph's default parameters.
    ///
    /// # Errors
    ///
    /// See [`spawn_with_parameters`](Self::spawn_with_parameters).
    pub fn spawn(
        program: Arc<CompiledGraph>,
        control: AudioControl,
        options: PlayOptions,
        capacity_frames: usize,
        duration_frames: Option<u64>,
    ) -> Result<Self> {
        Self::spawn_with_parameters(
            program,
            control,
            options,
            capacity_frames,
            duration_frames,
            &[],
        )
    }
    /// Applies initial overrides atomically before the worker can generate PCM.
    ///
    /// # Errors
    ///
    /// Invalid duration or parameters, the errors of
    /// [`AudioControl::play_stream`](crate::AudioControl::play_stream), and
    /// `audio.graph.worker` when the thread cannot start.
    pub fn spawn_with_parameters(
        program: Arc<CompiledGraph>,
        control: AudioControl,
        options: PlayOptions,
        capacity_frames: usize,
        duration_frames: Option<u64>,
        initial: &[ParameterUpdate<'_>],
    ) -> Result<Self> {
        let rate = control.lock()?.config.sample_rate;
        if duration_frames.is_some_and(|n| n > u64::from(rate) * 86_400) {
            return Err(error("audio.graph.duration", "Duration exceeds 24 hours"));
        }
        let mut instance = GraphInstance::new(program.clone(), rate)?;
        instance.set_parameters(initial)?;
        let (voice, writer) = control.play_stream(
            StreamConfig {
                sample_rate: rate,
                channels: 2,
                capacity_frames,
            },
            options,
        )?;
        let observer = writer.observer();
        let commands = Arc::new(Mutex::new(Commands {
            changes: [None; MAX_PARAMETERS],
            reset: None,
            finish: false,
        }));
        let status = Arc::new(Mutex::new(ProceduralStatus {
            state: ProceduralState::Running,
            generation: StreamGeneration(0),
            generated_frames: 0,
            error: None,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let producer = Producer {
            instance,
            writer,
            duration_frames,
            commands: commands.clone(),
            status: status.clone(),
            stop: stop.clone(),
        };
        let spawned = thread::Builder::new()
            .name("audio-procedural".into())
            .spawn(move || producer.run());
        let worker = match spawned {
            Ok(worker) => worker,
            Err(e) => {
                control.stop(voice);
                return Err(AudioError::new("audio.graph.worker", e.to_string()));
            }
        };
        Ok(Self {
            observer,
            program,
            control,
            voice,
            commands,
            status,
            stop,
            worker: Some(worker),
        })
    }
    /// Durable queue failure, preserved after cancellation and mixer retirement.
    pub fn failure(&self) -> Option<AudioError> {
        self.observer.failure()
    }
    #[cfg(test)]
    pub(crate) fn cancellation(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.stop.clone()
    }
    /// Voice that plays the generated stream.
    pub fn voice(&self) -> VoiceHandle {
        self.voice
    }
    /// Returns the current producer status.
    ///
    /// # Errors
    ///
    /// `audio.graph.worker` when the status lock is poisoned.
    pub fn status(&self) -> Result<ProceduralStatus> {
        self.status
            .lock()
            .map(|s| s.clone())
            .map_err(|_| error("audio.graph.worker", "Status lock poisoned"))
    }
    fn live(&self) -> Result<()> {
        if self.stop.load(Ordering::Acquire) || self.worker.as_ref().is_none_or(|w| w.is_finished())
        {
            Err(error("audio.graph.stopped", "Procedural voice stopped"))
        } else {
            Ok(())
        }
    }
    /// Latest update per variable replaces earlier pending values; storage never grows.
    ///
    /// # Errors
    ///
    /// `audio.graph.stopped`, `audio.graph.finished`, `audio.graph.worker`, or an invalid
    /// parameter batch.
    pub fn set_parameters(&self, values: &[ParameterUpdate<'_>]) -> Result<()> {
        self.live()?;
        let changes = updates(&self.program, values)?;
        let mut commands = self
            .commands
            .lock()
            .map_err(|_| error("audio.graph.worker", "Control mailbox poisoned"))?;
        if commands.finish
            || matches!(
                self.status()?.state,
                ProceduralState::Finished | ProceduralState::Failed | ProceduralState::Stopped
            )
        {
            return Err(error(
                "audio.graph.finished",
                "Reset before updating a finished or failed voice",
            ));
        }
        for (slot, change) in commands.changes.iter_mut().zip(changes) {
            if change.is_some() {
                *slot = change;
            }
        }
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
        Ok(())
    }
    /// Clears queued PCM with a fresh epoch, then restores defaults, phase/seeds and DSP state.
    ///
    /// # Errors
    ///
    /// See [`reset_with_parameters`](Self::reset_with_parameters).
    pub fn reset(&mut self) -> Result<StreamGeneration> {
        self.reset_with_parameters(&[])
    }
    /// Atomically resets state and applies overrides before the first new-generation sample.
    /// Invalid overrides leave the current epoch and queued PCM unchanged.
    ///
    /// # Errors
    ///
    /// `audio.graph.stopped`, `audio.graph.worker`, an invalid parameter batch, or the
    /// errors of the stream seek.
    pub fn reset_with_parameters(
        &mut self,
        values: &[ParameterUpdate<'_>],
    ) -> Result<StreamGeneration> {
        self.live()?;
        let changes = updates(&self.program, values)?;
        let mut commands = self
            .commands
            .lock()
            .map_err(|_| error("audio.graph.worker", "Control mailbox poisoned"))?;
        let generation = self.control.seek_stream(self.voice, 0)?;
        commands.changes = changes;
        commands.reset = Some(generation);
        commands.finish = false;
        publish(&self.status, ProceduralState::Running, generation, 0, None);
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
        Ok(generation)
    }
    /// Stops generation after any already-rendered pending block, then drains normal stream EOF.
    ///
    /// # Errors
    ///
    /// `audio.graph.stopped` or `audio.graph.worker`.
    pub fn finish(&self) -> Result<()> {
        self.live()?;
        self.commands
            .lock()
            .map_err(|_| error("audio.graph.worker", "Control mailbox poisoned"))?
            .finish = true;
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
        Ok(())
    }
    /// Stops the voice and joins the producer. Later calls do nothing.
    ///
    /// # Errors
    ///
    /// `audio.graph.worker` when the producer thread panicked.
    pub fn stop(&mut self) -> Result<()> {
        self.stop.store(true, Ordering::Release);
        self.control.stop(self.voice);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            if worker.join().is_err() {
                let failure = error("audio.graph.worker", "Producer thread panicked");
                if let Ok(mut status) = self.status.lock() {
                    status.state = ProceduralState::Failed;
                    status.error = Some(failure.clone());
                }
                return Err(failure);
            }
        }
        // A stop can overtake a reset before the worker adopts the newer epoch.
        if let Ok(mut status) = self.status.lock() {
            status.state = ProceduralState::Stopped;
            status.error = None;
        }
        Ok(())
    }
}
impl Drop for ProceduralStream {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn publish(
    status: &Mutex<ProceduralStatus>,
    state: ProceduralState,
    generation: StreamGeneration,
    generated_frames: u64,
    error: Option<AudioError>,
) {
    if let Ok(mut status) = status.lock() {
        if generation.0 < status.generation.0 {
            return;
        }
        *status = ProceduralStatus {
            state,
            generation,
            generated_frames,
            error,
        };
    }
}
