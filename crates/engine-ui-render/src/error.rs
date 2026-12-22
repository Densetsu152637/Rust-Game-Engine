//! The crate's error type and result alias.

use crate::gpu::MAX_UI_VERTICES;

/// The result of this crate's fallible functions.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error from registering, preparing or encoding the UI render features.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The UI meshes of one frame exceed [`MAX_UI_VERTICES`].
    #[error("UI draws exceed {max} vertices in one frame", max = MAX_UI_VERTICES)]
    TooManyVertices,
    /// A feature was encoded before `prepare` succeeded.
    #[error("{0} was not prepared")]
    NotPrepared(&'static str),
    /// `ui.sdf_text` encoded overlay items without the snapshot that listed them.
    #[error("SDF painter snapshot was not retained")]
    SnapshotNotRetained,
    /// An overlay token does not name a run of the retained snapshot.
    #[error("SDF overlay token is not in the retained snapshot")]
    UnknownOverlayToken,
    /// The render pipeline rejected a registration, texture upload or target request.
    #[error(transparent)]
    Pipeline(#[from] engine_render_pipeline::Error),
}
