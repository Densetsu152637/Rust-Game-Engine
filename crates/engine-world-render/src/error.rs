//! The crate's own failures. They reach callers through `engine_core::Result`, the error
//! type the render extension API (`engine_render_pipeline::PipelineFeature`) uses.

/// A failure of a world render feature.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum WorldRenderError {
    /// A feature encoded (or uploaded data) before `prepare` created its GPU objects.
    #[error("{feature} is not prepared")]
    NotPrepared {
        /// Name of the feature, such as `world.terrain`.
        feature: &'static str,
    },
    /// A thread panicked while it held the feature's shared GPU state.
    #[error("{feature} state poisoned")]
    Poisoned {
        /// Name of the feature whose state is poisoned.
        feature: &'static str,
    },
    /// The terrain's LOD settings do not fit its heightfield.
    #[error("{id}: {source}")]
    TerrainLod {
        /// Id of the terrain render item.
        id: String,
        /// Why the LOD layout was rejected.
        source: engine_terrain::Error,
    },
}

impl WorldRenderError {
    /// [`WorldRenderError::NotPrepared`] for `feature`.
    pub(crate) fn not_prepared(feature: &'static str) -> Self {
        Self::NotPrepared { feature }
    }
}
