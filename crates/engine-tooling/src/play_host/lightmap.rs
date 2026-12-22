//! The lightmap tasks of the editor. Each runs on a thread of its own, and nothing here waits for it:
//! the editor polls, and a cancel only sets a flag.
use crate::lightmap::report::{self, Detail};
use crate::lightmap::{
    BakeState, CollectRequest, LightmapToolError, RunRequest, ToolWarning, clear_scene, inspect,
    run,
};
use engine_core::{Error, Result};
use engine_editor::{
    LightmapAction, LightmapFailure, LightmapPhase, LightmapProgress, LightmapQuality,
    LightmapReport, LightmapRequest, LightmapState, LightmapStatus,
};
use engine_lightmap::{
    BakeControl, BakePhase, BakePreset, BakeProgress, BakeSettings, LightmapError,
};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};

type Outcome = std::result::Result<LightmapReport, LightmapToolError>;

/// The one lightmap task that can run at a time.
#[derive(Default)]
pub(super) struct LightmapTask {
    worker: Option<Worker>,
}

struct Worker {
    control: Arc<Control>,
    thread: JoinHandle<LightmapStatus>,
}

/// What the editor and the worker share.
#[derive(Default)]
struct Control {
    cancel: AtomicBool,
    /// The furthest progress so far, from [`pack`].
    progress: AtomicU64,
}

impl LightmapTask {
    pub(super) fn start(&mut self, request: LightmapRequest) -> Result<()> {
        self.start_work(move |control| perform(&request, control))
    }

    fn start_work(
        &mut self,
        work: impl FnOnce(&Control) -> LightmapStatus + Send + 'static,
    ) -> Result<()> {
        if self.worker.is_some() {
            return Err(Error::msg("A lightmap task is already running"));
        }
        let control = Arc::new(Control::default());
        let shared = Arc::clone(&control);
        let thread = thread::Builder::new()
            .name("lightmaps".into())
            .spawn(move || work(&shared))?;
        self.worker = Some(Worker { control, thread });
        Ok(())
    }

    pub(super) fn poll(&mut self) -> LightmapStatus {
        let ended = |worker: &mut Worker| worker.thread.is_finished();
        if let Some(worker) = self.worker.take_if(ended) {
            // The thread has ended, so this does not wait.
            return worker.thread.join().unwrap_or_else(|_| {
                LightmapStatus::Failed(LightmapFailure {
                    code: "lightmap.internal".into(),
                    message:
                        "The lightmap baker stopped because of an internal error. Bake again; \
                              if it happens again, please report it."
                            .into(),
                })
            });
        }
        match &self.worker {
            Some(worker) => {
                LightmapStatus::Running(unpack(worker.control.progress.load(Ordering::Relaxed)))
            }
            None => LightmapStatus::Idle,
        }
    }

    pub(super) fn cancel(&self) -> Result<()> {
        let worker = self.worker.as_ref();
        let worker = worker.ok_or_else(|| Error::msg("No lightmap task is running"))?;
        worker.control.cancel.store(true, Ordering::Release);
        Ok(())
    }
}

impl Drop for LightmapTask {
    /// Does not wait: the editor has cancelled the bake and seen its end before it closes. Otherwise
    /// the thread ends at its next look at the flag or with the process, and the next bake repairs
    /// what an interrupted publish left behind.
    fn drop(&mut self) {
        let _ = self.cancel();
    }
}

fn perform(request: &LightmapRequest, control: &Control) -> LightmapStatus {
    let result = match request.action {
        LightmapAction::Check => check(request),
        LightmapAction::Bake {
            force,
            replace_supplied,
        } => {
            let run = RunRequest {
                collect: collect_request(request),
                force,
                replace_supplied,
            };
            bake(request, &run, control)
        }
        LightmapAction::Clear => clear(request),
    };
    match result {
        Ok(report) => LightmapStatus::Finished(report),
        Err(LightmapToolError::Bake(LightmapError::Cancelled)) => LightmapStatus::Cancelled,
        Err(error) => LightmapStatus::Failed(LightmapFailure {
            code: error.code().to_owned(),
            message: explain(&error, request.action),
        }),
    }
}

fn collect_request(request: &LightmapRequest) -> CollectRequest {
    CollectRequest {
        scene: Some(request.scene.clone()),
        camera: None,
        settings: BakeSettings::preset(match request.quality {
            LightmapQuality::Draft => BakePreset::Draft,
            LightmapQuality::Final => BakePreset::Final,
        }),
    }
}

fn check(request: &LightmapRequest) -> Outcome {
    let found = inspect(&request.manifest, &collect_request(request))?;
    Ok(LightmapReport {
        state: Some(editor_state(found.state)),
        changed: false,
        notes: notes(&found.warnings),
    })
}

fn bake(request: &LightmapRequest, run_request: &RunRequest, control: &Control) -> Outcome {
    let progress = |progress: BakeProgress| {
        control
            .progress
            .fetch_max(pack(progress), Ordering::Relaxed);
    };
    // One hardware thread stays free for the window.
    let threads = report::default_threads().get().saturating_sub(1);
    let found = run(
        &request.manifest,
        run_request,
        &BakeControl {
            threads: NonZeroUsize::new(threads).unwrap_or(NonZeroUsize::MIN),
            cancel: &control.cancel,
            progress: &progress,
        },
    )?;
    let mut notes = notes(&found.warnings);
    if !found.cameras_set.is_empty() {
        notes.insert(
            0,
            format!(
                "Cameras that now use the asset with the lightmaps: {}.",
                found.cameras_set.len()
            ),
        );
    }
    Ok(LightmapReport {
        state: Some(LightmapState::Fresh),
        changed: found.baked,
        notes,
    })
}

fn clear(request: &LightmapRequest) -> Outcome {
    let warnings = clear_scene(&request.manifest, Some(&request.scene), false)?;
    Ok(LightmapReport {
        // The scene can have lightmaps from before its first bake again.
        state: None,
        changed: true,
        notes: notes(&warnings),
    })
}

fn editor_state(state: BakeState) -> LightmapState {
    match state {
        BakeState::Missing => LightmapState::Missing,
        BakeState::Fresh => LightmapState::Fresh,
        BakeState::Stale => LightmapState::Stale,
        BakeState::Incomplete => LightmapState::Incomplete,
        BakeState::Supplied => LightmapState::Supplied,
    }
}

/// The first warnings in words, and how many there are besides.
fn notes(warnings: &[ToolWarning]) -> Vec<String> {
    let mut notes: Vec<String> = report::warnings_json(warnings, Detail::BRIEF)
        .iter()
        .filter_map(|warning| warning["message"].as_str().map(str::to_owned))
        .collect();
    let more = warnings.len().saturating_sub(notes.len());
    if more > 0 {
        notes.push(format!("There are {more} more warnings."));
    }
    notes
}

/// The error and what to do about it. The shared advice names options of the command line where the
/// editor has a button.
fn explain(error: &LightmapToolError, action: LightmapAction) -> String {
    let advice = match (error, action) {
        (LightmapToolError::Supplied { .. }, LightmapAction::Clear) => Some(
            "Someone has added them since the bake. To drop them too, close the editor and run \
             `engine project lightmaps <manifest> --clear --replace-supplied`.",
        ),
        (LightmapToolError::Supplied { .. }, _) => {
            Some("To replace them, choose \"Check again\" and then \"Replace and bake...\".")
        }
        _ => report::advice(error),
    };
    match advice {
        Some(advice) => format!("{error}. {advice}"),
        None => error.to_string(),
    }
}

/// Steps in one phase: 0 to 1000 permille.
const STEPS: u64 = 1001;

/// One number that only grows during a bake. Reports come from all workers and out of order.
fn pack(progress: BakeProgress) -> u64 {
    let phase = match progress.phase {
        BakePhase::Prepare => 1,
        BakePhase::Trace => 2,
        BakePhase::Filter => 3,
        // A phase that this version does not know must not turn the display back.
        _ => return 0,
    };
    let permille = progress.done.saturating_mul(1000) / progress.total.max(1);
    phase * STEPS + permille.min(1000)
}

fn unpack(packed: u64) -> LightmapProgress {
    LightmapProgress {
        phase: match packed / STEPS {
            0 => LightmapPhase::Reading,
            1 => LightmapPhase::Preparing,
            2 => LightmapPhase::Tracing,
            _ => LightmapPhase::Finishing,
        },
        // Below 1001, so it always fits.
        permille: u16::try_from(packed % STEPS).unwrap_or(1000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn request(action: LightmapAction) -> LightmapRequest {
        LightmapRequest {
            manifest: "missing/project.json".into(),
            scene: "scene.json".into(),
            quality: LightmapQuality::Draft,
            action,
        }
    }

    const BAKE: LightmapAction = LightmapAction::Bake {
        force: false,
        replace_supplied: false,
    };

    fn ended(task: &mut LightmapTask) -> LightmapStatus {
        let start = Instant::now();
        loop {
            match task.poll() {
                LightmapStatus::Running(_) => {}
                status => return status,
            }
            assert!(start.elapsed().as_secs() < 30, "the task must end");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn progress_survives_packing_and_never_goes_back() {
        let at = |phase, done| {
            pack(BakeProgress {
                phase,
                done,
                total: 400,
            })
        };
        let shown = |phase, permille| LightmapProgress { phase, permille };
        assert_eq!(unpack(0), LightmapProgress::default());
        assert_eq!(
            unpack(at(BakePhase::Prepare, 0)),
            shown(LightmapPhase::Preparing, 0)
        );
        assert_eq!(
            unpack(at(BakePhase::Trace, 170)),
            shown(LightmapPhase::Tracing, 425)
        );
        assert_eq!(
            unpack(at(BakePhase::Filter, 400)),
            shown(LightmapPhase::Finishing, 1000)
        );
        assert!(at(BakePhase::Prepare, 400) < at(BakePhase::Trace, 0));
        assert!(at(BakePhase::Trace, 900) < at(BakePhase::Filter, 0));
        let empty = BakeProgress {
            phase: BakePhase::Trace,
            done: 0,
            total: 0,
        };
        assert_eq!(unpack(pack(empty)), shown(LightmapPhase::Tracing, 0));
    }

    #[test]
    fn a_cancel_returns_at_once_and_the_poll_reports_the_end() {
        let mut task = LightmapTask::default();
        assert_eq!(task.poll(), LightmapStatus::Idle);
        assert!(task.cancel().is_err());
        // The worker goes on only when it is cancelled, so waiting for it here would never end.
        task.start_work(|control| {
            while !control.cancel.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(1));
            }
            perform(&request(BAKE), control)
        })
        .unwrap();
        assert!(matches!(task.poll(), LightmapStatus::Running(_)));
        assert!(task.start(request(BAKE)).is_err(), "one task at a time");
        task.cancel().unwrap();
        assert_eq!(ended(&mut task), LightmapStatus::Cancelled);
        assert_eq!(task.poll(), LightmapStatus::Idle, "reported once");
    }

    #[test]
    fn dropping_the_task_cancels_it_without_waiting() {
        let mut task = LightmapTask::default();
        let (sender, receiver) = std::sync::mpsc::channel();
        task.start_work(move |control| {
            while !control.cancel.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(1));
            }
            let _ = sender.send(());
            LightmapStatus::Cancelled
        })
        .unwrap();
        drop(task);
        receiver.recv_timeout(Duration::from_secs(30)).unwrap();
    }

    #[test]
    fn a_panic_of_the_worker_is_a_failure() {
        let mut task = LightmapTask::default();
        task.start_work(|_| panic!("a bug of the baker")).unwrap();
        let LightmapStatus::Failed(failure) = ended(&mut task) else {
            panic!("the task must fail");
        };
        assert_eq!(failure.code, "lightmap.internal");
    }

    #[test]
    fn errors_say_what_to_do_in_the_editor() {
        let supplied = LightmapToolError::Supplied { asset: "gi".into() };
        assert!(explain(&supplied, BAKE).contains("Replace and bake..."));
        assert!(explain(&supplied, LightmapAction::Clear).contains("--clear --replace-supplied"));
        let busy = LightmapToolError::Busy;
        assert_eq!(busy.code(), LightmapFailure::BUSY);
        assert_eq!(
            explain(&busy, BAKE),
            "another lightmap bake is running. Wait until it has ended."
        );
    }
}
