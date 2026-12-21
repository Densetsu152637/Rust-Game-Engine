//! The producer thread of a procedural voice.

use super::{Commands, ProceduralState, ProceduralStatus};
use crate::graph::{
    GraphInstance, MAX_PARAMETERS,
    runtime::{Change, error},
};
use crate::{AudioError, Result, StreamGeneration, StreamState, StreamWriter};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const BLOCK: usize = 256;

/// Everything the producer thread owns.
pub(super) struct Producer {
    pub(super) instance: GraphInstance,
    pub(super) writer: StreamWriter,
    pub(super) duration_frames: Option<u64>,
    pub(super) commands: Arc<Mutex<Commands>>,
    pub(super) status: Arc<Mutex<ProceduralStatus>>,
    pub(super) stop: Arc<AtomicBool>,
}

/// Position of the producer within the current generation.
struct Progress {
    stereo: [[f32; 2]; BLOCK],
    pcm: [f32; BLOCK * 2],
    offset: usize,
    length: usize,
    generation: StreamGeneration,
    finish: bool,
}

/// Control requests taken from the mailbox in one step.
struct Request {
    reset: Option<StreamGeneration>,
    changes: [Option<Change>; MAX_PARAMETERS],
    finish: bool,
}

impl Producer {
    /// Produces PCM until the voice stops.
    pub(super) fn run(mut self) {
        let mut at = Progress {
            stereo: [[0.; 2]; BLOCK],
            pcm: [0.; BLOCK * 2],
            offset: 0,
            length: 0,
            generation: StreamGeneration(0),
            finish: false,
        };
        let mut active = true;
        loop {
            if self.stop.load(Ordering::Acquire) {
                self.report(ProceduralState::Stopped, at.generation, None);
                break;
            }
            let Some(request) = self.take_request() else {
                let e = error("audio.graph.worker", "Control mailbox poisoned");
                let _ = self.writer.fail(at.generation, e.clone());
                self.report(ProceduralState::Failed, at.generation, Some(e));
                break;
            };
            if let Some(reset) = request.reset {
                at.generation = reset;
                self.instance.reset();
                at.offset = 0;
                at.length = 0;
                active = true;
                at.finish = false;
            }
            self.instance.apply(&request.changes);
            at.finish |= request.finish;
            if self
                .writer
                .snapshot()
                .is_ok_and(|s| s.state == StreamState::Stopped)
            {
                self.report(ProceduralState::Stopped, at.generation, None);
                break;
            }
            if !active {
                thread::park_timeout(Duration::from_millis(50));
                continue;
            }
            match self.step(&mut at) {
                Ok(value) => active = value,
                Err(e) if e.code() == "audio.stream.stale" => {
                    let resetting = self.commands.lock().is_ok_and(|c| c.reset.is_some());
                    if !resetting {
                        self.report(ProceduralState::Failed, at.generation, Some(e));
                        active = false;
                    }
                }
                Err(e) => {
                    let _ = self.writer.fail(at.generation, e.clone());
                    self.report(ProceduralState::Failed, at.generation, Some(e));
                    active = false;
                }
            }
        }
    }

    /// Takes the pending requests; `None` when the mailbox is poisoned.
    fn take_request(&self) -> Option<Request> {
        let mut c = self.commands.lock().ok()?;
        let reset = c.reset.take();
        let changes = std::mem::replace(&mut c.changes, [None; MAX_PARAMETERS]);
        Some(Request {
            reset,
            changes,
            finish: c.finish,
        })
    }

    /// Queues pending PCM, else renders the next block. Returns whether the
    /// producer stays active.
    fn step(&mut self, at: &mut Progress) -> Result<bool> {
        if at.offset < at.length {
            let frames = self
                .writer
                .write(at.generation, &at.pcm[at.offset..at.length])?;
            at.offset += frames * 2;
            if frames == 0 {
                self.report(ProceduralState::Backpressure, at.generation, None);
                thread::park_timeout(Duration::from_millis(2));
            } else {
                self.report(ProceduralState::Running, at.generation, None);
            }
            return Ok(true);
        }
        let remaining = self.duration_frames.map_or(BLOCK as u64, |n| {
            n.saturating_sub(self.instance.generated_frames())
        });
        if at.finish || remaining == 0 {
            self.writer.finish(at.generation)?;
            self.report(ProceduralState::Finished, at.generation, None);
            return Ok(false);
        }
        let count = remaining.min(BLOCK as u64) as usize;
        self.instance.render(&mut at.stereo[..count])?;
        for (pair, frame) in at.pcm[..count * 2]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(&at.stereo[..count])
        {
            *pair = *frame;
        }
        at.offset = 0;
        at.length = count * 2;
        Ok(true)
    }

    /// Publishes the status with the current generated frame count.
    fn report(
        &self,
        state: ProceduralState,
        generation: StreamGeneration,
        error: Option<AudioError>,
    ) {
        publish(
            &self.status,
            state,
            generation,
            self.instance.generated_frames(),
            error,
        );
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
