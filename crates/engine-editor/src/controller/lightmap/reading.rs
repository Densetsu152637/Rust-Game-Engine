//! Reading the open project again on another thread: to go on with what is on disk, or only to find
//! out whether the open scene is still the one on disk.
use super::{EditorController, LightmapActivity, LightmapFailure, LightmapReport};
use engine_project::SceneDocument;
use std::path::PathBuf;
use std::thread::{self, JoinHandle};

pub(super) type Reader = JoinHandle<engine_project::Result<SceneDocument>>;

fn spawn_reader(manifest: PathBuf) -> std::io::Result<Reader> {
    thread::Builder::new()
        .name("project-reader".into())
        .spawn(move || SceneDocument::load(manifest))
}

impl EditorController {
    /// Reads the project to go on with it. The document cannot change until that has succeeded.
    pub(super) fn start_reading(&mut self) {
        let Some(document) = &self.document else {
            return;
        };
        let manifest = document.project().manifest.clone();
        self.lightmaps.outdated = true;
        match spawn_reader(manifest) {
            Ok(reader) => {
                self.lightmaps.reader = Some(reader);
                self.lightmaps.activity = LightmapActivity::Reading;
            }
            Err(error) => self.reading_failed(&error.to_string()),
        }
    }

    pub(super) fn poll_reader(&mut self) -> bool {
        match self.take_read() {
            Some(Ok(document)) => {
                self.adopt(document);
                true
            }
            Some(Err(error)) => {
                self.reading_failed(&error);
                false
            }
            None => false,
        }
    }

    /// Goes on with a check: the host has found the state of the files, but the open document can be
    /// older than they are. The author can edit meanwhile.
    pub(super) fn start_comparing(&mut self, report: LightmapReport) {
        let Some(document) = &self.document else {
            return;
        };
        match spawn_reader(document.project().manifest.clone()) {
            Ok(reader) => {
                self.lightmaps.reader = Some(reader);
                self.lightmaps.found = report;
                self.lightmaps.activity = LightmapActivity::Checking;
            }
            Err(error) => {
                self.disk_differs(Err(error.to_string()));
            }
        }
    }

    /// Ends a check. Returns true when the project on disk was another one and has been taken over.
    pub(super) fn poll_comparison(&mut self) -> bool {
        let Some(read) = self.take_read() else {
            return false;
        };
        let report = std::mem::take(&mut self.lightmaps.found);
        // A save during the check wrote the file itself, and left no key.
        let (Some(key), Some(open)) = (&self.lightmaps.checked, &self.document) else {
            return false;
        };
        let same = read.as_ref().is_ok_and(|read| {
            read.revision() == key.revision && read.project().assets == open.project().assets
        });
        if same {
            self.lightmaps.state = report.state;
            self.lightmaps.notes = report.notes;
            return false;
        }
        // The report may be from before the change, so the state stays unknown.
        self.disk_differs(read)
    }

    /// Takes over a project that another program has changed, or warns when that would lose edits or
    /// disturb the game. Returns whether it was taken over.
    fn disk_differs(&mut self, read: Result<SceneDocument, String>) -> bool {
        if self.playing || self.is_dirty() {
            let mut message = String::from(
                "Another program changed the project after it was read here. Saving the scene would \
                 undo that change. Stop the game and take back unsaved changes with Undo or Redo, \
                 then choose \"Read project again\".",
            );
            if let Err(error) = read {
                message.push_str(&format!(" The project cannot be read now: {error}."));
            }
            self.record_error(&message);
            self.lightmaps.fail(LightmapFailure {
                code: LightmapFailure::CHANGED.into(),
                message,
            });
            return false;
        }
        match read {
            Ok(document) => {
                self.lightmaps.notice = Some("Another program changed the project.".into());
                self.adopt(document);
                true
            }
            Err(error) => {
                self.lightmaps.outdated = true;
                self.reading_failed(&error);
                false
            }
        }
    }

    /// What the reader has read, once it has ended.
    fn take_read(&mut self) -> Option<Result<SceneDocument, String>> {
        let finished = |reader: &mut Reader| reader.is_finished();
        let reader = self.lightmaps.reader.take_if(finished)?;
        self.lightmaps.activity = LightmapActivity::Idle;
        // The thread has ended, so this does not wait.
        Some(match reader.join() {
            Ok(read) => read.map_err(|error| error.to_string()),
            Err(_) => Err("the reader stopped unexpectedly".into()),
        })
    }

    /// Goes on with the project as it is on disk. The selection stays. A document whose scene and
    /// assets are the same as before keeps its undo history; the history of another one would bring
    /// the old lightmap bindings back.
    fn adopt(&mut self, read: SceneDocument) {
        self.lightmaps.outdated = false;
        // The open scene is the one on disk from here on.
        let failure = self.lightmaps.failure.as_ref();
        if failure.is_some_and(LightmapFailure::is_changed) {
            self.lightmaps.failure = None;
        }
        let same = self.document.as_ref().is_some_and(|open| {
            open.snapshot() == read.snapshot() && open.project().assets == read.project().assets
        });
        let mut message = self.lightmaps.notice.take().unwrap_or_default();
        if !same {
            self.document = Some(read);
            if !message.is_empty() {
                message.push(' ');
            }
            message.push_str("The scene was read again. Its undo history was cleared.");
        }
        let known = self.lightmaps.state.is_some() || self.lightmaps.failure.is_some();
        self.lightmaps.checked = self.lightmap_key().filter(|_| known);
        if self.lightmaps.failure.is_some() {
            // The failure stays the status.
            self.prune_selection();
        } else {
            let done = "The project is up to date.";
            self.succeed(if message.is_empty() { done } else { &message });
        }
        self.lightmaps.notice = (!message.is_empty()).then_some(message);
    }

    fn reading_failed(&mut self, error: &str) {
        let mut message = format!(
            "The project could not be read again: {error}. Until that succeeds the scene cannot be \
             edited or saved, because that would undo changes on disk. Remove the cause, then \
             choose \"Read project again\"."
        );
        if let Some(former) = &self.lightmaps.failure {
            message = format!("{} {message}", former.message);
        }
        self.record_error(&message);
        self.lightmaps.fail(LightmapFailure {
            code: "lightmap.reload".into(),
            message,
        });
    }
}
