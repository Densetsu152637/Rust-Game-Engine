//! Portable visual authoring editor. Tooling injects a compiler-backed `PlayHost`.
//! Legacy Win32 smoke controls remain confined to the native module.

#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::undocumented_unsafe_blocks
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod controller;
mod error;
#[cfg(windows)]
mod native;
mod portable;

pub use controller::{
    EditorController, LightmapAction, LightmapActivity, LightmapFailure, LightmapPhase,
    LightmapProgress, LightmapQuality, LightmapReport, LightmapRequest, LightmapState,
    LightmapStatus, PlayHost, PlayStatus,
};
pub use engine_core::Result;
pub use error::EditorError;
pub use portable::ViewNavigation;

/// Opens the portable desktop editor on the calling UI thread and returns when
/// the window closes.
///
/// # Errors
///
/// Returns the failure to load the project at `manifest`, or
/// [`EditorError::Window`] when the window or its graphics context cannot be
/// created or the event loop fails.
pub fn run(manifest: impl AsRef<std::path::Path>, host: Box<dyn PlayHost>) -> Result<()> {
    portable::run(manifest.as_ref(), host)
}

/// Opens the editor without a project: a launcher with the recent projects, a native
/// "Open project..." dialog and a manifest path field. A chosen manifest is loaded like
/// [`run`] loads it and the editor continues in the same window. Returns when the window
/// closes, on the calling UI thread.
///
/// The recent list holds at most 10 canonical manifest paths in `editor/recent.json`
/// under the platform's per-user data directory and is written after a successful open.
///
/// # Errors
///
/// Returns [`EditorError::Window`] when the window or its graphics context cannot be
/// created or the event loop fails. A project that does not load is shown in the
/// launcher instead of being returned.
pub fn run_launcher(host: Box<dyn PlayHost>) -> Result<()> {
    portable::run_launcher(host)
}

/// Native controls verified by the bounded smoke test. This is structural UI
/// evidence, not a claim about subjective layout quality or physical input.
#[derive(Debug, Clone)]
pub struct NativeSmokeReport {
    /// Native child controls created in the window.
    pub controls_created: usize,
    /// Entities in the opened scene.
    pub entities_listed: usize,
    /// Whether at least one asset picker offered a choice and applied it.
    pub picker_edit_applied: bool,
    /// Whether the window was gone after the message loop ended.
    pub window_closed: bool,
}

/// Creates a real native window, exercises hierarchy/inspector/picker command
/// paths, and closes it automatically. The smoke does not save authored edits.
///
/// # Errors
///
/// On Windows, returns [`EditorError::Smoke`] when the project does not open or a
/// check fails, [`EditorError::Win32`] or [`EditorError::Callback`] when the
/// window, its controls or its message loop fail, and a parse error when the
/// position field does not hold a number. On other platforms it always returns
/// [`EditorError::SmokeUnsupported`].
pub fn native_smoke(
    manifest: impl AsRef<std::path::Path>,
    host: Box<dyn PlayHost>,
) -> Result<NativeSmokeReport> {
    #[cfg(windows)]
    {
        native::run(
            manifest.as_ref(),
            host,
            Some(std::time::Duration::from_millis(150)),
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (manifest, host);
        Err(EditorError::SmokeUnsupported.into())
    }
}
