//! The crate's own failures. They reach callers through `engine_core::Result`, which is
//! `anyhow::Result` in a default build and so matches the untyped result of the render
//! extension API (`engine_render_pipeline::PipelineFeature`) until
//! `std-render-pipeline-errors` types that trait.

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
    ///
    /// The message already carries `reason`, so it is not exposed as
    /// [`std::error::Error::source`]: chain renderers would print it twice.
    #[error("{id}: {reason}")]
    TerrainLod {
        /// Id of the terrain render item.
        id: String,
        /// Why the LOD layout was rejected.
        reason: engine_terrain::Error,
    },
}

impl WorldRenderError {
    /// [`WorldRenderError::NotPrepared`] for `feature`.
    pub(crate) fn not_prepared(feature: &'static str) -> Self {
        Self::NotPrepared { feature }
    }
}

#[cfg(test)]
mod tests {
    use super::WorldRenderError;
    use std::error::Error as _;

    #[test]
    fn terrain_lod_message_carries_the_reason_once() {
        let error = WorldRenderError::TerrainLod {
            id: "hills".to_owned(),
            reason: engine_terrain::Error::new("lod", "too many levels"),
        };
        assert_eq!(error.to_string(), "hills: lod: too many levels");
        assert!(error.source().is_none());
        let chain = engine_core::Error::from(error)
            .chain()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(": ");
        assert_eq!(chain.matches("too many levels").count(), 1, "{chain}");
    }
}
