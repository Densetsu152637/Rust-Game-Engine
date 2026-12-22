//! The editor's own failures.
use std::path::PathBuf;

/// A failure raised by the editor itself.
///
/// The fallible editor API returns [`engine_core::Result`], because it also
/// forwards failures of the scene document, the renderer and the
/// [`PlayHost`](crate::PlayHost). The editor's own failures are this type inside
/// that error, so `error.downcast_ref::<EditorError>()` recovers them.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EditorError {
    /// The controller has no open project.
    #[error("no project is open")]
    NoProject,
    /// Something the action works on, such as a scene, graph or preview, is not open.
    #[error("{0}")]
    Unavailable(&'static str),
    /// The inspector needs a selected entity.
    #[error("select an entity first")]
    NoSelection,
    /// A selection named an entity the open scene does not contain.
    #[error("selected entity does not exist: {id}")]
    UnknownEntity {
        /// The unknown entity ID.
        id: String,
    },
    /// Unsaved edits block the action until they are saved or discarded.
    #[error("{0}")]
    Unsaved(&'static str),
    /// A save found that another program changed a file of the project after it was read here, and
    /// wrote nothing.
    #[error(
        "another program changed {} after it was read here, so nothing was saved: read the project \
         again, or save over the change",
        .file.display()
    )]
    ChangedOnDisk {
        /// The changed file, relative to the project.
        file: PathBuf,
    },
    /// The action does not fit the current play or reload state.
    #[error("{0}")]
    PlayState(&'static str),
    /// The play host reported a rejected reload or an unsuccessful stop; this is
    /// its message.
    #[error("{0}")]
    Play(String),
    /// The action does not fit the current lightmap task, or no such task can start; this says what
    /// to do.
    #[error("{0}")]
    Lightmap(&'static str),
    /// An inspector value could not be used.
    #[error("{0}")]
    InvalidInput(&'static str),
    /// The viewport picking buffer could not be built.
    #[error("{0}")]
    Picking(String),
    /// The editor window or its graphics context failed.
    #[error("{0}")]
    Window(String),
    /// A Win32 call of the native controls failed.
    #[error("{action}: Windows error {code}")]
    Win32 {
        /// What the editor was doing.
        action: &'static str,
        /// The thread's last Win32 error code.
        code: u32,
    },
    /// A native window callback failed or panicked.
    #[error("{0}")]
    Callback(String),
    /// A check of the native smoke exercise failed.
    #[error("{0}")]
    Smoke(String),
    /// The native smoke exercise exists on Windows only.
    #[error("native editor smoke is supported on Windows only")]
    SmokeUnsupported,
}
