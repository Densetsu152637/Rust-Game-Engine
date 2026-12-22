//! The error of the lightmap tools and its stable codes.
use engine_lightmap::LightmapError;
use std::path::PathBuf;

/// Why a lightmap tool failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LightmapToolError {
    /// The baker rejected the input or stopped.
    #[error(transparent)]
    Bake(#[from] LightmapError),
    /// The project could not be read or written.
    #[error(transparent)]
    Project(#[from] engine_project::Error),
    /// Cameras of the scene have an atmosphere, which the baker cannot light with yet.
    #[error("cameras with an atmosphere cannot be baked yet: {}", .cameras.join(", "))]
    AtmosphereUnsupported {
        /// Entity IDs of the cameras.
        cameras: Vec<String>,
    },
    /// Baking without the sky adds to the probes of the asset, which already hold bounced light.
    #[error("sky realtime cannot be combined with the local probes of {asset}")]
    SkyRealtimeWithProbes {
        /// ID of the `indirect` asset.
        asset: String,
    },
    /// The cameras of the scene name different `indirect` assets.
    #[error("camera {camera} uses {asset}, but the bake targets {target}")]
    CameraConflict {
        /// Entity ID of the camera.
        camera: String,
        /// ID of the asset that the camera names.
        asset: String,
        /// ID of the asset that the bake writes.
        target: String,
    },
    /// Nothing would show the lightmaps.
    #[error("the scene has no Camera3D")]
    NoCamera,
    /// An entity marked static that can move or change shape.
    #[error("{entity} cannot be static: {reason}")]
    NotStatic {
        /// Entity ID.
        entity: String,
        /// What makes it dynamic.
        reason: String,
    },
    /// The scene has no receiver.
    #[error("nothing is marked LightmapStatic to receive light")]
    NothingToBake,
    /// The asset holds lightmaps from another source, which a bake would replace.
    #[error("{asset} holds lightmaps that this tool did not bake")]
    Supplied {
        /// ID of the `indirect` asset.
        asset: String,
    },
    /// A source file differs from what the bake read.
    #[error("{path} changed during the bake")]
    Conflict {
        /// The changed file.
        path: PathBuf,
    },
    /// Another process holds the lock of the project.
    #[error("another lightmap bake is running")]
    Busy,
    /// A bake record is damaged or names files that are not the baker's own.
    #[error("invalid bake record {path}: {message}")]
    Record {
        /// The record file.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// Publishing failed, and so did putting the old files back.
    #[error("{message}; restoring the project failed: {restore}")]
    Restore {
        /// Why publishing failed.
        message: String,
        /// Why the old files could not be put back.
        restore: String,
    },
    /// A part whose roadmap node has not landed; names the function.
    #[error("not supported yet: {0}")]
    Unsupported(&'static str),
}

impl LightmapToolError {
    /// Stable code, such as `lightmap.atmosphere.unsupported`, `lightmap.sky.probes`,
    /// `lightmap.camera.conflict`, `lightmap.supplied`, `lightmap.conflict`, `lightmap.busy`.
    ///
    /// A project error keeps the code of its first diagnostic.
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::Bake(error) => bake_code(error),
            Self::Project(error) => error
                .diagnostics
                .first()
                .map_or("lightmap.project", |diagnostic| diagnostic.code.as_str()),
            Self::AtmosphereUnsupported { .. } => "lightmap.atmosphere.unsupported",
            Self::SkyRealtimeWithProbes { .. } => "lightmap.sky.probes",
            Self::CameraConflict { .. } => "lightmap.camera.conflict",
            Self::NoCamera => "lightmap.camera.missing",
            Self::NotStatic { .. } => "lightmap.static.invalid",
            Self::NothingToBake => "lightmap.static.missing",
            Self::Supplied { .. } => "lightmap.supplied",
            Self::Conflict { .. } => "lightmap.conflict",
            Self::Busy => "lightmap.busy",
            Self::Record { .. } => "lightmap.record",
            Self::Restore { .. } => "lightmap.restore",
            Self::Unsupported(_) => "lightmap.unsupported",
        }
    }
}

/// Stable code of an error of the baker.
fn bake_code(error: &LightmapError) -> &'static str {
    match error {
        LightmapError::Setting { .. } => "lightmap.setting",
        LightmapError::Input { .. } => "lightmap.input",
        LightmapError::Limit { .. } => "lightmap.limit",
        LightmapError::MissingUv2 { .. } => "lightmap.uv2.missing",
        LightmapError::InvalidUv2 { .. } => "lightmap.uv2.invalid",
        LightmapError::AtlasFull { .. } => "lightmap.atlas.full",
        LightmapError::Cancelled => "lightmap.cancelled",
        LightmapError::Unsupported(_) => "lightmap.bake.unsupported",
        LightmapError::Internal(_) => "lightmap.internal",
        // The enum is non-exhaustive: a new variant needs its own code here.
        _ => "lightmap.bake",
    }
}
