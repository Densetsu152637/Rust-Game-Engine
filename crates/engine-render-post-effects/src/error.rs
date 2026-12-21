//! The crate's error type.

/// Why a post-effect control call or feature encode failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PostEffectsError {
    /// Settings outside their documented ranges; nothing was changed.
    #[error("invalid settings: {0}")]
    InvalidSettings(String),
    /// A thread panicked while holding the named shared controls.
    #[error("{0} lock poisoned")]
    LockPoisoned(&'static str),
    /// The named feature encoded before the pipeline prepared it.
    #[error("{0} not prepared")]
    NotPrepared(&'static str),
    /// The named feature ran without the motion vectors it declares.
    #[error("{0} requires motion vectors")]
    MissingMotionVectors(&'static str),
    /// The view's projection cannot be inverted into view-space depth.
    #[error("invalid projection: {0}")]
    InvalidProjection(&'static str),
    /// A history pixel outside the history texture.
    #[error("pixel {pixel:?} is outside the {size:?} history")]
    PixelOutOfBounds {
        /// The requested pixel.
        pixel: [u32; 2],
        /// Size of the history.
        size: [u32; 2],
    },
}

/// Result alias for this crate, defaulting to [`PostEffectsError`].
pub type Result<T, E = PostEffectsError> = std::result::Result<T, E>;

/// Return type of the [`engine_render_pipeline::PipelineFeature`] methods: the
/// pipeline's boxed [`engine_render_pipeline::BoxResult`]. Every
/// [`PostEffectsError`] converts into it with `?`.
pub(crate) type FeatureResult = engine_render_pipeline::BoxResult<()>;

/// Returns `InvalidSettings(message())` unless `condition` holds.
pub(crate) fn check_setting(condition: bool, message: impl FnOnce() -> String) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(PostEffectsError::InvalidSettings(message()))
    }
}
