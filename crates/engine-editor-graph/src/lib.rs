//! Generic authoring over the shared graph model. Domains own schemas and compilation.
//!
//! * [`GraphSession`]: an in-memory document of one graph kind with validation,
//!   undo and redo.
//! * [`GraphFile`]: a session bound to a project file, with conflict-checked saves.
//! * [`GraphCanvas`]: the egui node canvas, inspector and diagnostics panel.
//!
//! See `docs/editor-graph.md`.
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod canvas;
mod file;
mod session;
pub use canvas::GraphCanvas;
pub use file::{FileError, GraphFile};
pub use session::GraphSession;
#[cfg(test)]
mod tests;
