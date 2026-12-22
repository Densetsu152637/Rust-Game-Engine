//! Checking, baking and clearing the lightmaps of the open scene. The host does the work on its own
//! thread; this side decides what is allowed, keeps the result and reads the project again.
//!
//! A bake rewrites the scene file. So from its start until the project has been read again, the
//! document cannot be edited, saved or played: otherwise the next save would put the old
//! lightmap bindings back.
use super::EditorController;
use crate::EditorError;
use engine_core::Result;
use std::path::PathBuf;

mod reading;

/// How long a bake takes and how good it looks. The quality is part of the state of a bake: a scene
/// baked with one is [`LightmapState::Stale`] for the other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LightmapQuality {
    /// A quick look.
    Draft,
    /// For the finished game.
    #[default]
    Final,
}

/// What the host does with the lightmaps of a scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightmapAction {
    /// Find the state and write nothing.
    Check,
    /// Bake the scene and write the result into the project.
    Bake {
        /// Bake even when the lightmaps are up to date.
        force: bool,
        /// Replace lightmaps that the engine did not bake.
        replace_supplied: bool,
    },
    /// Delete the bake and restore what the scene had before it.
    Clear,
}

/// One task for the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightmapRequest {
    /// The manifest of the project.
    pub manifest: PathBuf,
    /// The path of the scene, relative to the project.
    pub scene: PathBuf,
    /// The quality to bake with or to compare with. A clear ignores it.
    pub quality: LightmapQuality,
    /// What to do.
    pub action: LightmapAction,
}

/// How the lightmaps on disk relate to the saved scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightmapState {
    /// The scene was never baked.
    Missing,
    /// The lightmaps belong to the scene as it is.
    Fresh,
    /// The scene or the quality differs from the last bake.
    Stale,
    /// Files are missing or were changed, or a bake was interrupted.
    Incomplete,
    /// The lightmaps come from the author or from another tool.
    Supplied,
}

/// The steps of a bake, in order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LightmapPhase {
    /// Reads the scene and lays out the maps. It reports no progress of its own.
    #[default]
    Reading,
    /// Builds the scene to trace.
    Preparing,
    /// Traces the light.
    Tracing,
    /// Removes noise, then writes the files.
    Finishing,
}

/// How far a bake has come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LightmapProgress {
    /// The running step.
    pub phase: LightmapPhase,
    /// The finished part of the step, 0 to 1000.
    pub permille: u16,
}

/// The result of a task that did not fail.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LightmapReport {
    /// The state afterwards, when the task knows it.
    pub state: Option<LightmapState>,
    /// Whether files of the project were written.
    pub changed: bool,
    /// Warnings and other remarks for the author, one sentence or more each.
    pub notes: Vec<String>,
}

/// Why a task failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightmapFailure {
    /// A stable code. [`LightmapFailure::BUSY`] and [`LightmapFailure::CHANGED`] have a display of
    /// their own.
    pub code: String,
    /// What went wrong and what to do about it, in plain words.
    pub message: String,
}

impl LightmapFailure {
    /// The code for a project whose lightmaps another program is baking or clearing.
    pub const BUSY: &'static str = "lightmap.busy";

    /// The code for a project that another program changed after it was opened, while unsaved edits
    /// or a running game keep the editor from reading it again.
    pub const CHANGED: &'static str = "lightmap.changed";

    /// Whether another program holds the lightmaps of the project.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.code == Self::BUSY
    }

    /// Whether another program changed the project after it was opened.
    #[must_use]
    pub fn is_changed(&self) -> bool {
        self.code == Self::CHANGED
    }

    /// Whether a save of the open scene can undo what another program wrote.
    #[must_use]
    pub fn is_from_another_program(&self) -> bool {
        self.is_busy() || self.is_changed()
    }
}

/// The task of a host, as [`PlayHost::poll_lightmaps`](super::PlayHost::poll_lightmaps) reports it. Every value but `Running` is
/// reported once and ends the task; after that the host is `Idle`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LightmapStatus {
    /// There is no task.
    Idle,
    /// The task is running.
    Running(LightmapProgress),
    /// The task has ended.
    Finished(LightmapReport),
    /// The task has failed. Files may have changed.
    Failed(LightmapFailure),
    /// The bake was cancelled and has changed no file.
    Cancelled,
}

/// What the editor is doing with lightmaps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LightmapActivity {
    /// Nothing.
    #[default]
    Idle,
    /// The host finds the state. The scene can be edited meanwhile.
    Checking,
    /// The host bakes.
    Baking {
        /// How far it has come.
        progress: LightmapProgress,
        /// Whether it was told to stop.
        cancelling: bool,
    },
    /// The host removes the bake.
    Clearing,
    /// The project is read again from disk.
    Reading,
}

const BUSY: &str = "the lightmaps of this scene are being written: wait until that has ended, or \
    cancel the bake";
const OUTDATED: &str = "the project on disk is newer than the open scene: read the project again \
    in the Lightmaps window first";
/// In place of the advice to save, which would destroy the work of the other program.
const TAKE_BACK: &str = "take back your changes with Undo or Redo first: saving them would undo what \
    another program wrote";

/// The saved scene and the quality that a state belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    revision: String,
    quality: LightmapQuality,
}

/// What the controller knows about the lightmaps of the open scene.
#[derive(Default)]
pub(super) struct Lightmaps {
    activity: LightmapActivity,
    quality: LightmapQuality,
    /// What `state`, or the failure in its place, was found for.
    checked: Option<Key>,
    state: Option<LightmapState>,
    failure: Option<LightmapFailure>,
    notes: Vec<String>,
    /// How the last bake or clear ended.
    notice: Option<String>,
    reader: Option<reading::Reader>,
    /// What the host found, while a check compares the open scene with the file.
    found: LightmapReport,
    /// The files of the project may have changed since the document was read.
    outdated: bool,
}

impl Lightmaps {
    /// Drops the result of a running check: the scene file is another one now.
    pub(super) fn scene_saved(&mut self) {
        if self.activity == LightmapActivity::Checking {
            self.checked = None;
        }
    }

    /// Drops everything known about the former project. A running check goes on, and its result is
    /// ignored.
    pub(super) fn forget(&mut self) {
        *self = Self {
            activity: self.activity,
            quality: self.quality,
            ..Self::default()
        };
    }

    fn is_busy(&self) -> bool {
        !matches!(
            self.activity,
            LightmapActivity::Idle | LightmapActivity::Checking
        )
    }

    /// Fails while files of the project are being written or read again.
    pub(super) fn refuse_busy(&self) -> Result<()> {
        if self.is_busy() {
            return Err(EditorError::Lightmap(BUSY).into());
        }
        Ok(())
    }

    /// Fails while the document must not change or be saved.
    pub(super) fn refuse_changes(&self) -> Result<()> {
        self.refuse_busy()?;
        if self.outdated {
            return Err(EditorError::Lightmap(OUTDATED).into());
        }
        Ok(())
    }

    /// Whether another program held the lightmaps and may still write them, or has changed the
    /// project after the document was read. A task that did not get the lock itself does not end this.
    fn in_use_elsewhere(&self) -> bool {
        self.failure
            .as_ref()
            .is_some_and(LightmapFailure::is_from_another_program)
    }

    fn fail(&mut self, failure: LightmapFailure) {
        self.state = None;
        self.notes.clear();
        self.failure = Some(failure);
    }
}

impl EditorController {
    /// Whether the host can bake lightmaps.
    #[must_use]
    pub fn offers_lightmaps(&self) -> bool {
        self.host.offers_lightmaps()
    }

    /// What the editor is doing with lightmaps.
    #[must_use]
    pub fn lightmap_activity(&self) -> LightmapActivity {
        self.lightmaps.activity
    }

    /// Whether files of the project are being written or read again. Until that has ended the scene
    /// cannot be edited, saved, played or closed.
    #[must_use]
    pub fn is_lightmap_busy(&self) -> bool {
        self.lightmaps.is_busy()
    }

    /// The state of the lightmaps. `None` when it is not known for the scene as it is and the
    /// chosen quality, for example with unsaved edits.
    #[must_use]
    pub fn lightmap_state(&self) -> Option<LightmapState> {
        self.lightmap_state_is_current()
            .then_some(self.lightmaps.state)
            .flatten()
    }

    /// Why the last task failed. [`LightmapFailure::BUSY`] stays through later checks and cancelled
    /// bakes until the open scene is known to have what the other program wrote, and
    /// [`LightmapFailure::CHANGED`] until the project was read again.
    #[must_use]
    pub fn lightmap_failure(&self) -> Option<&LightmapFailure> {
        self.lightmaps.failure.as_ref()
    }

    /// The remarks of the last task.
    #[must_use]
    pub fn lightmap_notes(&self) -> &[String] {
        &self.lightmaps.notes
    }

    /// How the last bake or clear ended, and what was lost by reading the project again.
    #[must_use]
    pub fn lightmap_notice(&self) -> Option<&str> {
        self.lightmaps.notice.as_deref()
    }

    /// Whether the open scene may be older than its file. It then cannot be edited or saved before
    /// [`read_project_again`](Self::read_project_again) succeeds.
    #[must_use]
    pub fn is_document_outdated(&self) -> bool {
        self.lightmaps.outdated
    }

    /// The quality for the next bake and for the state.
    #[must_use]
    pub fn lightmap_quality(&self) -> LightmapQuality {
        self.lightmaps.quality
    }

    /// Chooses the quality. The state is unknown until the next check.
    pub fn set_lightmap_quality(&mut self, quality: LightmapQuality) {
        self.lightmaps.quality = quality;
    }

    /// Why no bake, check or clear can start now, and what to do about it.
    #[must_use]
    pub fn lightmap_refusal(&self) -> Option<&'static str> {
        if !self.offers_lightmaps() {
            Some("this editor was built without the lightmap baker")
        } else if self.document.is_none() {
            Some("open a project first")
        } else if self.is_lightmap_busy() {
            Some(BUSY)
        } else if self.lightmaps.outdated {
            Some(OUTDATED)
        } else if self.playing {
            Some("stop the game first: a bake changes files that the game reads")
        } else if self.is_dirty() && self.lightmaps.in_use_elsewhere() {
            Some(TAKE_BACK)
        } else if self.is_dirty() {
            Some("save the scene first: a bake reads the scene from disk")
        } else if self.lightmaps.activity == LightmapActivity::Checking {
            Some("wait until the check of the lightmaps has ended")
        } else {
            None
        }
    }

    /// Whether the state is unknown and a check could find it.
    #[must_use]
    pub fn needs_lightmap_check(&self) -> bool {
        self.lightmap_refusal().is_none() && !self.lightmap_state_is_current()
    }

    fn lightmap_state_is_current(&self) -> bool {
        let Some(document) = self.document.as_ref().filter(|d| !d.is_dirty()) else {
            return false;
        };
        self.lightmaps.checked.as_ref().is_some_and(|key| {
            key.quality == self.lightmaps.quality && key.revision == document.revision()
        })
    }

    /// Starts to find the state of the lightmaps; [`poll_lightmaps`](Self::poll_lightmaps)
    /// receives it. When another program has changed the project meanwhile, the project is read again;
    /// with unsaved edits or during play it stays, and the check ends with
    /// [`LightmapFailure::CHANGED`].
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Lightmap`] with the [refusal](Self::lightmap_refusal), or the host's
    /// failure to start.
    pub fn check_lightmaps(&mut self) -> Result<()> {
        self.start_lightmaps(LightmapAction::Check)?;
        self.lightmaps.activity = LightmapActivity::Checking;
        Ok(())
    }

    /// Starts to bake the saved scene. `force` bakes also when the lightmaps are up to date, and
    /// `replace_supplied` replaces lightmaps that the engine did not bake.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Lightmap`] with the [refusal](Self::lightmap_refusal), such as while
    /// playing or with unsaved edits, or the host's failure to start.
    pub fn bake_lightmaps(&mut self, force: bool, replace_supplied: bool) -> Result<()> {
        let action = LightmapAction::Bake {
            force,
            replace_supplied,
        };
        let result = self.start_lightmaps(action);
        if result.is_ok() {
            self.lightmaps.notice = None;
            self.lightmaps.activity = LightmapActivity::Baking {
                progress: LightmapProgress::default(),
                cancelling: false,
            };
        }
        self.finish("Baking lightmaps", result)
    }

    /// Starts to delete the bake of the scene. The caller asks the user first.
    ///
    /// # Errors
    ///
    /// As [`bake_lightmaps`](Self::bake_lightmaps).
    pub fn clear_lightmaps(&mut self) -> Result<()> {
        let result = self.start_lightmaps(LightmapAction::Clear);
        if result.is_ok() {
            self.lightmaps.notice = None;
            self.lightmaps.activity = LightmapActivity::Clearing;
        }
        self.finish("Removing the lightmap bake", result)
    }

    /// Tells the running bake to stop, without waiting for it. A bake that has begun to write its
    /// files ends normally.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Lightmap`] when no bake is running, or the host's failure to cancel.
    pub fn cancel_lightmaps(&mut self) -> Result<()> {
        let result = match &mut self.lightmaps.activity {
            LightmapActivity::Baking { cancelling, .. } => {
                let result = self.host.cancel_lightmaps();
                *cancelling |= result.is_ok();
                result
            }
            _ => Err(EditorError::Lightmap("no lightmap bake is running").into()),
        };
        self.finish("Cancelling the lightmap bake", result)
    }

    /// Starts to read the open project again on another thread. The document is replaced, and its
    /// undo history lost, only when the scene or the list of assets has changed.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::NoProject`] when nothing is open, and [`EditorError::Lightmap`]
    /// while a bake or clear runs, during play or with unsaved edits.
    pub fn read_project_again(&mut self) -> Result<()> {
        let result = (|| -> Result<()> {
            self.lightmaps.refuse_busy()?;
            if self.document.is_none() {
                return Err(EditorError::NoProject.into());
            }
            if self.playing {
                return Err(EditorError::Lightmap("stop the game first").into());
            }
            if self.is_dirty() {
                let reason = if self.lightmaps.in_use_elsewhere() {
                    TAKE_BACK
                } else {
                    "save the scene first"
                };
                return Err(EditorError::Lightmap(reason).into());
            }
            if self.lightmaps.activity == LightmapActivity::Checking {
                return Err(EditorError::Lightmap(
                    "wait until the check of the lightmaps has ended",
                )
                .into());
            }
            Ok(())
        })();
        if result.is_ok() {
            self.lightmaps.state = None;
            self.lightmaps.failure = None;
            self.lightmaps.notice = None;
            self.start_reading();
        }
        self.finish("Reading the project again", result)
    }

    /// Takes over the progress and results of the running task without waiting for it. Returns true
    /// when the project was read again: previews of it must then be built anew, also when the
    /// scene has the same revision, because the maps may differ.
    #[must_use]
    pub fn poll_lightmaps(&mut self) -> bool {
        match self.lightmaps.activity {
            LightmapActivity::Idle => false,
            LightmapActivity::Reading => self.poll_reader(),
            LightmapActivity::Checking if self.lightmaps.reader.is_some() => self.poll_comparison(),
            _ => {
                self.poll_lightmap_host();
                false
            }
        }
    }

    fn start_lightmaps(&mut self, action: LightmapAction) -> Result<()> {
        if let Some(reason) = self.lightmap_refusal() {
            return Err(EditorError::Lightmap(reason).into());
        }
        let document = self.document.as_ref().ok_or(EditorError::NoProject)?;
        let request = LightmapRequest {
            manifest: document.project().manifest.clone(),
            scene: document.snapshot().source.clone(),
            quality: self.lightmaps.quality,
            action,
        };
        let key = self.lightmap_key();
        let started = self.host.start_lightmaps(request);
        let in_use = self.lightmaps.in_use_elsewhere();
        if !in_use {
            self.lightmaps.failure = None;
        }
        self.lightmaps.notes.clear();
        if action == LightmapAction::Check {
            self.lightmaps.state = None;
            // Set also when the start failed, so that a caller that checks whenever the state is
            // unknown does not try again and again.
            self.lightmaps.checked = key;
        }
        if let Err(error) = &started
            && !in_use
        {
            self.lightmaps.failure = Some(host_failure(format!("{error:#}")));
        }
        started
    }

    fn lightmap_key(&self) -> Option<Key> {
        self.document.as_ref().map(|document| Key {
            revision: document.revision().to_owned(),
            quality: self.lightmaps.quality,
        })
    }

    fn poll_lightmap_host(&mut self) {
        let status = self
            .host
            .poll_lightmaps()
            .unwrap_or_else(|error| LightmapStatus::Failed(host_failure(format!("{error:#}"))));
        match status {
            LightmapStatus::Running(now) => {
                if let LightmapActivity::Baking { progress, .. } = &mut self.lightmaps.activity {
                    *progress = now;
                }
            }
            LightmapStatus::Idle => {
                self.lightmaps_failed(host_failure("The task ended without a result.".into()));
            }
            LightmapStatus::Finished(report) => self.lightmaps_finished(report),
            LightmapStatus::Failed(failure) => self.lightmaps_failed(failure),
            LightmapStatus::Cancelled => {
                self.lightmaps.activity = LightmapActivity::Idle;
                let message = "The bake was cancelled. The project is unchanged.";
                self.lightmaps.notice = Some(message.into());
                self.succeed(message);
                if self.lightmaps.in_use_elsewhere() {
                    // Not changed by this bake, but maybe by the other program.
                    self.start_reading();
                }
            }
        }
    }

    fn lightmaps_finished(&mut self, report: LightmapReport) {
        let activity = std::mem::take(&mut self.lightmaps.activity);
        let message = match activity {
            LightmapActivity::Baking { cancelling, .. } => match (report.changed, cancelling) {
                (false, _) => "The lightmaps were already up to date.",
                (true, false) => "The lightmaps were baked.",
                (true, true) => {
                    "The lightmaps were baked: the bake was already writing its files when it was \
                     cancelled."
                }
            },
            LightmapActivity::Clearing => "The lightmap bake was removed.",
            _ => {
                self.check_finished(report);
                return;
            }
        };
        // The task had the lock, so the other program has ended.
        self.lightmaps.failure = None;
        self.lightmaps.state = report.state;
        let mut notice = message.to_owned();
        if activity == LightmapActivity::Clearing {
            // The check that follows a clear replaces the notes.
            for note in report.notes {
                notice.push(' ');
                notice.push_str(&note);
            }
        } else {
            self.lightmaps.notes = report.notes;
        }
        self.succeed(&notice);
        self.lightmaps.notice = Some(notice);
        // Also when this task wrote nothing: it found the files as another program may have left
        // them, and the open document can be older than that.
        self.start_reading();
    }

    fn check_finished(&mut self, report: LightmapReport) {
        // Another project was opened, or the scene saved, during the check when no key is left.
        if self.lightmaps.checked.is_none() {
            return;
        }
        if !self.lightmaps.in_use_elsewhere() {
            // The state is that of the files, which says nothing about the open document.
            self.start_comparing(report);
            return;
        }
        // The document cannot be replaced after an edit or during play: the warning stays.
        if self.playing || !self.lightmap_state_is_current() {
            return;
        }
        // A check needs no lock, so the other program can still be running. Only a finished bake on
        // disk shows that it is not.
        if report.state == Some(LightmapState::Fresh) {
            self.lightmaps.failure = None;
            self.lightmaps.state = report.state;
            self.lightmaps.notes = report.notes;
        }
        self.lightmaps.notice = None;
        self.start_reading();
    }

    fn lightmaps_failed(&mut self, failure: LightmapFailure) {
        let activity = std::mem::take(&mut self.lightmaps.activity);
        if activity == LightmapActivity::Checking {
            if self.lightmaps.checked.is_some() && !self.lightmaps.in_use_elsewhere() {
                self.lightmaps.fail(failure);
            }
            return;
        }
        self.record_error(&failure.message);
        self.lightmaps.fail(failure);
        // A failed task normally leaves the files as they were, but not always.
        self.start_reading();
    }
}

fn host_failure(message: String) -> LightmapFailure {
    LightmapFailure {
        code: "lightmap.host".into(),
        message,
    }
}
