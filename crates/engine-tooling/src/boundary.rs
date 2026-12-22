//! Converts engine-core failures into this crate's `anyhow` errors.

use engine_core::IntoStdError;

/// The error side of an `engine_core::Result`, under either result alias.
pub(crate) trait IntoAnyhow {
    /// The failure as an `anyhow::Error` with the same message and source chain.
    ///
    /// An `anyhow::Error` (the default alias) passes through unchanged, so the
    /// concrete type inside it can still be downcast for exit codes and
    /// diagnostics.
    fn into_anyhow(self) -> anyhow::Error;
}

impl IntoAnyhow for anyhow::Error {
    fn into_anyhow(self) -> anyhow::Error {
        self
    }
}

impl IntoAnyhow for engine_core::Error {
    fn into_anyhow(self) -> anyhow::Error {
        self.into_std().into()
    }
}
