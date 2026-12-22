//! Reading the open project again on another thread, to go on with what is on disk.
use super::{EditorController, LightmapActivity, LightmapFailure};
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

    /// Compares the files with what the document last read or wrote, as a save does, to tell the
    /// author early. When another program changed them, the project is read again, or a warning
    /// takes the place of the state when that would lose edits or disturb the game. Returns whether
    /// they changed.
    pub(super) fn notice_another_program(&mut self) -> bool {
        let document = self.document.as_ref();
        let Some(file) = document.and_then(SceneDocument::changed_file) else {
            return false;
        };
        let missing = document.is_some_and(|open| {
            file == open.snapshot().source && !open.project().root.join(file).exists()
        });
        let message = if missing {
            // A save needs the file, so it cannot offer a choice.
            format!(
                "The scene file {} is missing. Put it back before you save.",
                file.display()
            )
        } else {
            format!(
                "Another program changed {} after it was read here. Choose \"Read project again\", or \
                 save the scene to choose which version stays.",
                file.display()
            )
        };
        if self.playing || self.is_dirty() {
            self.record_error(&message);
            self.lightmaps.fail(LightmapFailure {
                code: LightmapFailure::CHANGED.into(),
                message,
            });
        } else {
            // What was found may be from before the change.
            self.lightmaps.state = None;
            self.lightmaps.notes.clear();
            self.lightmaps.notice = Some("Another program changed the project.".into());
            self.start_reading();
        }
        true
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
        let Some(document) = &mut self.document else {
            return;
        };
        let same = document.adopt(read);
        let mut message = self.lightmaps.notice.take().unwrap_or_default();
        if !same {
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
