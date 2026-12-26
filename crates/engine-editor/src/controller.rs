use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

use engine_core::Result;
use engine_project::{EditOperation, Project, SceneDocument};

use crate::EditorError;

mod lightmap;
pub use lightmap::{
    LightmapAction, LightmapActivity, LightmapFailure, LightmapPhase, LightmapProgress,
    LightmapQuality, LightmapReport, LightmapRequest, LightmapState, LightmapStatus,
};

/// Native runtime state reported by the compiler/launcher owned by tooling.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlayStatus {
    /// The first build of this play session is in progress.
    Compiling,
    /// The game is running.
    Running,
    /// The previous game runs while a candidate compiles/reaches readiness.
    Reloading,
    /// Candidate rejected before teardown; the previous game is still active.
    ReloadFailed {
        /// Why the candidate was rejected.
        message: String,
    },
    /// The game is no longer running.
    Stopped {
        /// Whether it ended without failure.
        success: bool,
        /// How or why it ended.
        message: String,
    },
}

/// Tooling supplies native compilation and process ownership. `start` receives an
/// isolated clone containing unsaved authored edits. It must not alter the source
/// project files. `stop` must release the generation before reporting success.
/// Hosts queue compilation in a worker. Polling activation may wait for the
/// previous generation's bounded graceful teardown before starting a candidate.
pub trait PlayHost {
    /// Starts building and running `project`.
    ///
    /// # Errors
    ///
    /// Returns the host's failure to accept the generation; the controller then
    /// ends the document's play state.
    fn start(&mut self, project: Project) -> Result<()>;
    /// Prepare a replacement without stopping the running game. Activation
    /// happens at poll after readiness and successful previous-game teardown.
    ///
    /// # Errors
    ///
    /// Returns the host's failure to accept the replacement.
    fn reload(&mut self, project: Project) -> Result<()>;
    /// Discard only the pending candidate; retain the previous game.
    ///
    /// # Errors
    ///
    /// Returns the host's failure to discard the candidate; the controller then
    /// still treats the reload as pending.
    fn cancel_reload(&mut self) -> Result<()>;
    /// Stops the game and discards any pending candidate.
    ///
    /// # Errors
    ///
    /// Returns the host's failure to release the generation; the controller then
    /// stays in play mode.
    fn stop(&mut self) -> Result<()>;
    /// Reports the current state of the build or game.
    ///
    /// # Errors
    ///
    /// Returns the host's failure to determine that state.
    fn poll(&mut self) -> Result<PlayStatus>;
    /// Whether this host can bake lightmaps. A host that says no gets none of the calls below, and
    /// the editor does not show the action.
    fn offers_lightmaps(&self) -> bool {
        false
    }
    /// Starts a lightmap task on another thread and returns at once. The editor starts one task at a
    /// time.
    ///
    /// # Errors
    ///
    /// Returns the host's failure to start the task; the default refuses every request.
    fn start_lightmaps(&mut self, request: LightmapRequest) -> Result<()> {
        let _ = request;
        Err(EditorError::Lightmap("this host has no lightmap baker").into())
    }
    /// Reports the lightmap task without waiting for it.
    ///
    /// # Errors
    ///
    /// Returns the host's failure to determine the status; the controller then treats the task as
    /// failed.
    fn poll_lightmaps(&mut self) -> Result<LightmapStatus> {
        Ok(LightmapStatus::Idle)
    }
    /// Tells the running bake to stop and returns at once. [`poll_lightmaps`](Self::poll_lightmaps)
    /// reports when it has stopped.
    ///
    /// # Errors
    ///
    /// Returns the host's failure to cancel; the default has nothing to cancel.
    fn cancel_lightmaps(&mut self) -> Result<()> {
        Err(EditorError::Lightmap("no lightmap bake is running").into())
    }
}

/// Safe editor state independent of native controls. Failed open/reload retains
/// the current document; all edits use optimistic revision checks from the model.
///
/// Actions that change the document or play state record their outcome in
/// [`status`](Self::status), [`diagnostics`](Self::diagnostics) and
/// [`log`](Self::log).
///
/// ```
/// use engine_editor::{EditorController, EditorError, PlayHost, PlayStatus};
/// use engine_project::Project;
///
/// struct IdleHost;
/// impl PlayHost for IdleHost {
///     fn start(&mut self, _: Project) -> engine_core::Result<()> {
///         Ok(())
///     }
///     fn reload(&mut self, _: Project) -> engine_core::Result<()> {
///         Ok(())
///     }
///     fn cancel_reload(&mut self) -> engine_core::Result<()> {
///         Ok(())
///     }
///     fn stop(&mut self) -> engine_core::Result<()> {
///         Ok(())
///     }
///     fn poll(&mut self) -> engine_core::Result<PlayStatus> {
///         Ok(PlayStatus::Running)
///     }
/// }
///
/// let mut editor = EditorController::new(Box::new(IdleHost));
/// assert_eq!(editor.status(), "No project open");
/// let error = editor.save().expect_err("nothing to save");
/// assert!(matches!(
///     error.downcast_ref::<EditorError>(),
///     Some(EditorError::NoProject)
/// ));
/// assert_eq!(editor.status(), "no project is open");
/// ```
#[must_use]
pub struct EditorController {
    document: Option<SceneDocument>,
    manifest: Option<PathBuf>,
    /// Selected entity IDs in selection order; the last is the active entity.
    selection: Vec<String>,
    host: Box<dyn PlayHost>,
    playing: bool,
    runtime_running: bool,
    reloading: bool,
    status: String,
    diagnostics: Vec<String>,
    log: VecDeque<String>,
    lightmaps: lightmap::Lightmaps,
}

impl EditorController {
    /// An editor with no open project that plays games through `host`.
    pub fn new(host: Box<dyn PlayHost>) -> Self {
        Self {
            document: None,
            manifest: None,
            selection: Vec::new(),
            host,
            playing: false,
            runtime_running: false,
            reloading: false,
            status: "No project open".into(),
            diagnostics: Vec::new(),
            log: VecDeque::new(),
            lightmaps: lightmap::Lightmaps::default(),
        }
    }

    /// The open scene document.
    #[must_use]
    pub fn document(&self) -> Option<&SceneDocument> {
        self.document.as_ref()
    }
    /// The manifest path of the open project.
    #[must_use]
    pub fn manifest(&self) -> Option<&Path> {
        self.manifest.as_deref()
    }
    /// The active entity: the most recently selected one.
    #[must_use]
    pub fn selected(&self) -> Option<&str> {
        self.selection.last().map(String::as_str)
    }
    /// Every selected entity in selection order (the last is active).
    #[must_use]
    pub fn selection(&self) -> &[String] {
        &self.selection
    }
    /// Whether `id` is selected.
    #[must_use]
    pub fn is_selected(&self, id: &str) -> bool {
        self.selection.iter().any(|selected| selected == id)
    }
    /// Whether the open document has unsaved edits.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.document.as_ref().is_some_and(SceneDocument::is_dirty)
    }
    /// Whether a play session is active, including while it compiles.
    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.playing
    }
    /// Whether the game is running with no reload pending.
    #[must_use]
    pub fn can_reload_play(&self) -> bool {
        self.runtime_running && !self.reloading
    }
    /// Whether a replacement game is being prepared.
    #[must_use]
    pub fn is_reloading_play(&self) -> bool {
        self.reloading
    }
    /// The outcome of the latest recorded action or poll; a failure message may
    /// span several lines.
    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }
    /// Messages of the latest recorded failure; empty after a recorded success.
    #[must_use]
    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }
    /// Recorded outcomes, oldest first, at most 200.
    #[must_use]
    pub fn log(&self) -> &VecDeque<String> {
        &self.log
    }

    /// Makes `id` the only selected entity, or clears the selection.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::UnknownEntity`] when the open scene has no such
    /// entity, or no scene is open; the selection is unchanged.
    pub fn select(&mut self, id: Option<String>) -> Result<()> {
        self.select_many(id.into_iter().collect())
    }

    /// Replaces the selection. Duplicates collapse (keeping the last position);
    /// the last entry becomes the active entity. Unknown IDs are rejected and
    /// leave the selection unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::UnknownEntity`] for the first ID that is not an
    /// entity of the open scene.
    pub fn select_many(&mut self, ids: Vec<String>) -> Result<()> {
        for id in &ids {
            if !self.has_entity(id) {
                return Err(EditorError::UnknownEntity { id: id.clone() }.into());
            }
        }
        let mut selection: Vec<String> = Vec::with_capacity(ids.len());
        for id in ids {
            selection.retain(|existing| existing != &id);
            selection.push(id);
        }
        self.selection = selection;
        Ok(())
    }

    /// Adds `id` if absent (making it active) or removes it if present.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::UnknownEntity`] when `id` is being added and is not
    /// an entity of the open scene.
    pub fn toggle_selection(&mut self, id: &str) -> Result<()> {
        let mut selection = self.selection.clone();
        if let Some(index) = selection.iter().position(|existing| existing == id) {
            selection.remove(index);
        } else {
            selection.push(id.to_owned());
        }
        self.select_many(selection)
    }

    /// Adds `id` to the selection and makes it active.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::UnknownEntity`] when `id` is not an entity of the
    /// open scene.
    pub fn extend_selection(&mut self, id: &str) -> Result<()> {
        let mut selection = self.selection.clone();
        selection.push(id.to_owned());
        self.select_many(selection)
    }

    fn has_entity(&self, id: &str) -> bool {
        self.document
            .as_ref()
            .is_some_and(|d| d.snapshot().entities.iter().any(|e| e.id == id))
    }

    fn prune_selection(&mut self) {
        let Some(document) = &self.document else {
            self.selection.clear();
            return;
        };
        let entities = &document.snapshot().entities;
        self.selection
            .retain(|id| entities.iter().any(|entity| &entity.id == id));
    }

    /// Opens the project at `manifest`, stopping any play session, and selects
    /// its first entity.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Unsaved`] when there are unsaved edits and
    /// `discard_unsaved` is false, [`EditorError::Lightmap`] while a lightmap
    /// task writes the project or it is read again, the failure to load the
    /// project, or the host's failure to stop the game. The current document is
    /// kept.
    pub fn open(&mut self, manifest: impl AsRef<Path>, discard_unsaved: bool) -> Result<()> {
        let result = (|| -> Result<()> {
            self.lightmaps.refuse_busy()?;
            if self.is_dirty() && !discard_unsaved {
                return Err(EditorError::Unsaved(
                    "unsaved edits: save or explicitly discard before opening another project",
                )
                .into());
            }
            let candidate = SceneDocument::load(manifest.as_ref())?;
            if self.playing {
                self.stop()?;
            }
            self.document = Some(candidate);
            self.manifest = Some(manifest.as_ref().to_path_buf());
            self.lightmaps.forget();
            self.selection = self
                .document
                .as_ref()
                .and_then(|d| d.snapshot().entities.first().map(|e| e.id.clone()))
                .into_iter()
                .collect();
            Ok(())
        })();
        self.finish("Project opened", result)
    }

    /// Reads the open project from disk again, as [`open`](Self::open) does.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::NoProject`] when nothing is open, and otherwise
    /// fails as [`open`](Self::open) does. `NoProject` is returned without being
    /// recorded in the status or log.
    pub fn reload(&mut self, discard_unsaved: bool) -> Result<()> {
        let path = self.manifest.clone().ok_or(EditorError::NoProject)?;
        self.open(path, discard_unsaved)
    }

    /// Applies one edit to the scene if it is still at `expected_revision`.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::NoProject`] when nothing is open,
    /// [`EditorError::Lightmap`] while a lightmap task writes the project and
    /// until it has been read again, or the document's
    /// rejection of a stale revision or invalid edit.
    pub fn apply(&mut self, operation: EditOperation, expected_revision: &str) -> Result<()> {
        let result = self.document_mut().and_then(|document| {
            document
                .apply(operation, expected_revision)
                .map(|_| ())
                .map_err(Into::into)
        });
        self.finish("Scene edit applied", result)
    }

    /// Writes the scene to disk, unless another program changed the project after it was read here.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::ChangedOnDisk`] when another program changed the scene
    /// or the manifest, [`EditorError::NoProject`] when nothing is open,
    /// [`EditorError::Lightmap`] while a lightmap task writes the project and
    /// until it has been read again, or the document's
    /// failure to save.
    pub fn save(&mut self) -> Result<()> {
        self.write_scene("Scene saved", SceneDocument::save)
    }

    /// Writes the scene to disk and replaces the change that the last refused save found. For the
    /// answer to [`EditorError::ChangedOnDisk`], after the user has confirmed it;
    /// [`reload`](Self::reload) is the other answer.
    ///
    /// # Errors
    ///
    /// As [`save`](Self::save), with [`EditorError::ChangedOnDisk`] when another program changed a
    /// file again after the refused save: the user must then be asked again.
    pub fn save_over_changes(&mut self) -> Result<()> {
        self.write_scene(
            "Scene saved over the change of another program",
            SceneDocument::save_over_changes,
        )
    }

    fn write_scene(
        &mut self,
        success: &str,
        write: fn(&mut SceneDocument, &str) -> engine_project::Result<String>,
    ) -> Result<()> {
        let result = self.document_mut().and_then(|document| {
            let revision = document.revision().to_owned();
            write(document, &revision).map(|_| ()).map_err(save_error)
        });
        if result.is_ok() {
            self.lightmaps.scene_saved();
        }
        self.finish(success, result)
    }

    /// Reverts the latest edit.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::NoProject`] when nothing is open,
    /// [`EditorError::Lightmap`] while a lightmap task writes the project and
    /// until it has been read again, or the document's
    /// failure to undo, such as an empty history.
    pub fn undo(&mut self) -> Result<()> {
        let result = self.document_mut().and_then(|document| {
            let revision = document.revision().to_owned();
            document.undo(&revision).map(|_| ()).map_err(Into::into)
        });
        self.finish("Undo applied", result)
    }

    /// Reapplies the latest undone edit.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::NoProject`] when nothing is open,
    /// [`EditorError::Lightmap`] while a lightmap task writes the project and
    /// until it has been read again, or the document's
    /// failure to redo, such as an empty history.
    pub fn redo(&mut self) -> Result<()> {
        let result = self.document_mut().and_then(|document| {
            let revision = document.revision().to_owned();
            document.redo(&revision).map(|_| ()).map_err(Into::into)
        });
        self.finish("Redo applied", result)
    }

    /// Starts an isolated play session from the authored scene, including
    /// unsaved edits.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::PlayState`] when a session is already active,
    /// [`EditorError::NoProject`] when nothing is open, [`EditorError::Lightmap`]
    /// while a lightmap task writes the project and until it has been read again,
    /// the document's failure to begin play, or the host's failure to start.
    pub fn play(&mut self) -> Result<()> {
        let result = (|| -> Result<()> {
            if self.playing {
                return Err(
                    EditorError::PlayState("an isolated play session is already active").into(),
                );
            }
            let document = self.document_mut()?;
            let revision = document.revision().to_owned();
            let project = document.begin_play(&revision)?;
            if let Err(error) = self.host.start(project) {
                self.document_mut()?.end_play();
                return Err(error);
            }
            self.playing = true;
            Ok(())
        })();
        self.finish(
            "Preparing isolated native play; authored scene is unchanged",
            result,
        )
    }

    /// Rebuild gameplay using the current authored snapshot, including unsaved
    /// edits. Runtime state remains in the old process until replacement.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::PlayState`] unless a game is running with no reload
    /// pending, the failure to validate the scene, or the host's failure to
    /// accept the replacement.
    pub fn reload_play(&mut self) -> Result<()> {
        let result = (|| -> Result<()> {
            if !self.can_reload_play() {
                return Err(EditorError::PlayState(
                    "a running game with no pending reload is required",
                )
                .into());
            }
            let document = self.document.as_ref().ok_or(EditorError::NoProject)?;
            let mut project = document.project().clone();
            project.scene = document.snapshot().clone();
            project.validate_scene(&project.scene)?;
            self.host.reload(project)?;
            self.reloading = true;
            Ok(())
        })();
        self.finish("Preparing replacement; previous game continues", result)
    }

    /// Discards the pending replacement game and keeps the running one.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::PlayState`] when no reload is pending, or the
    /// host's failure to discard the candidate.
    pub fn cancel_play_reload(&mut self) -> Result<()> {
        let result = (|| -> Result<()> {
            if !self.reloading {
                return Err(EditorError::PlayState("no game reload is pending").into());
            }
            self.host.cancel_reload()?;
            self.reloading = false;
            Ok(())
        })();
        self.finish(
            "Reload cancelled; previous game retained if still running",
            result,
        )
    }

    /// Ends the play session; does nothing when none is active.
    ///
    /// # Errors
    ///
    /// Returns the host's failure to stop the game; the session stays active.
    pub fn stop(&mut self) -> Result<()> {
        if !self.playing {
            return Ok(());
        }
        let result = (|| {
            self.host.stop()?;
            self.playing = false;
            self.runtime_running = false;
            self.reloading = false;
            if let Some(document) = &mut self.document {
                document.end_play();
            }
            Ok(())
        })();
        self.finish("Play stopped; runtime state discarded", result)
    }

    /// Polls compiler/runtime progress without modifying authored state.
    ///
    /// # Errors
    ///
    /// Returns the host's polling failure, or [`EditorError::Play`] with its
    /// message when it rejected a replacement or the game stopped unsuccessfully.
    pub fn poll(&mut self) -> Result<()> {
        if !self.playing {
            return Ok(());
        }
        match self.host.poll() {
            Ok(PlayStatus::Compiling) => {
                self.runtime_running = false;
                self.status = "Compiling native runtime; authored scene is unchanged".into();
                Ok(())
            }
            Ok(PlayStatus::Reloading) => {
                self.runtime_running = true;
                self.reloading = true;
                self.status = "Preparing replacement; previous game continues".into();
                Ok(())
            }
            Ok(PlayStatus::ReloadFailed { message }) => {
                self.runtime_running = true;
                self.reloading = false;
                self.finish("Reload failed", Err(EditorError::Play(message).into()))
            }
            Ok(PlayStatus::Running) => {
                self.runtime_running = true;
                if self.reloading {
                    self.reloading = false;
                    return self.finish(
                        "Game reloaded from authored snapshot; runtime state restarted",
                        Ok(()),
                    );
                }
                self.status = "Native play running; authored scene is unchanged".into();
                Ok(())
            }
            Ok(PlayStatus::Stopped { success, message }) => {
                self.playing = false;
                self.runtime_running = false;
                self.reloading = false;
                if let Some(document) = &mut self.document {
                    document.end_play();
                }
                if success {
                    self.finish(&format!("Play finished: {message}"), Ok(()))
                } else {
                    self.finish("Play failed", Err(EditorError::Play(message).into()))
                }
            }
            Err(error) => self.finish("Play status failed", Err(error)),
        }
    }

    /// Protects unsaved content before a native window closes.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Unsaved`] when there are unsaved edits and
    /// `discard_unsaved` is false, [`EditorError::Lightmap`] while a lightmap
    /// task writes the project or it is read again, or the host's failure to stop
    /// the game.
    pub fn close(&mut self, discard_unsaved: bool) -> Result<()> {
        let result = (|| -> Result<()> {
            self.lightmaps.refuse_busy()?;
            if self.is_dirty() && !discard_unsaved {
                return Err(EditorError::Unsaved(
                    "unsaved edits: save or explicitly discard before closing",
                )
                .into());
            }
            self.stop()
        })();
        self.finish("Editor closed", result)
    }

    pub(crate) fn record_error(&mut self, error: impl std::fmt::Display) {
        let message = error.to_string();
        self.status = message.clone();
        self.diagnostics = vec![message.clone()];
        self.append_log(message);
    }

    /// Register a graph through the same write guard as scene edits.
    pub(crate) fn create_behavior_tree(&mut self, name: &str) -> Result<()> {
        self.document_mut()?.create_behavior_tree(name)?;
        Ok(())
    }

    /// The document for an edit, a save or play. Refused while a lightmap task writes the scene file,
    /// and until the project has been read again after that.
    fn document_mut(&mut self) -> Result<&mut SceneDocument> {
        self.lightmaps.refuse_changes()?;
        Ok(self.document.as_mut().ok_or(EditorError::NoProject)?)
    }

    fn finish(&mut self, success: &str, result: Result<()>) -> Result<()> {
        match &result {
            Ok(()) => self.succeed(success),
            Err(error) => self.record_error(format!("{error:#}")),
        }
        result
    }

    fn succeed(&mut self, message: &str) {
        self.prune_selection();
        self.status = message.into();
        self.diagnostics.clear();
        self.append_log(message.into());
    }

    fn append_log(&mut self, message: String) {
        if self.log.len() == 200 {
            self.log.pop_front();
        }
        self.log.push_back(message);
    }
}

/// The failure of a save, with the type of the editor when the user can choose how to go on.
fn save_error(error: engine_project::Error) -> engine_core::Error {
    let first = error.diagnostics.first();
    match first.filter(|found| found.code == SceneDocument::CHANGED_ON_DISK) {
        Some(found) => EditorError::ChangedOnDisk {
            file: found.file.clone(),
        }
        .into(),
        None => error.into(),
    }
}

impl Drop for EditorController {
    fn drop(&mut self) {
        // Best effort process cleanup if the host closes unexpectedly. Explicit
        // stop/close is required to report errors to the user.
        if self.playing {
            let _ = self.host.stop();
        }
    }
}
