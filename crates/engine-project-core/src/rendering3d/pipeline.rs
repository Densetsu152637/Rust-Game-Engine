//! Render feature overrides and the reported state of the render pipeline.
use serde::Serialize;
use std::collections::BTreeMap;

/// Most render feature overrides one camera may author.
pub const MAX_RENDER_FEATURE_OVERRIDES: usize = 64;
/// Longest render feature name, in bytes.
pub const MAX_RENDER_FEATURE_NAME_BYTES: usize = 64;

/// Whether `name` is a valid render feature name (1..=64 bytes of `[a-z0-9._-]`).
pub fn valid_render_feature_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_RENDER_FEATURE_NAME_BYTES
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

/// Whether the renderer has drawn a frame with the reported feature state.
#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RenderPipelineState {
    /// No 3D frame rendered (for example a headless run); `features` lists
    /// what the renderer would resolve for the active camera.
    #[default]
    NotRendered,
    /// A frame was rendered.
    Rendered,
}

/// One render feature in the active camera's view.
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct RenderFeatureView {
    /// Feature name.
    pub name: String,
    /// Stage name (`opaque`, `post_process`, `overlay`, ...).
    pub stage: String,
    /// Whether the feature is on.
    pub enabled: bool,
    /// `default`, `view_override`, `required` or `required_override_ignored`.
    pub source: String,
    /// `ran`, `idle`, `disabled`, `superseded`, `replaced_by_host`, `pending`.
    pub activity: String,
}

/// Most features one status lists.
pub const MAX_REPORTED_RENDER_FEATURES: usize = 256;

/// Renderer-reported render feature list and per-view state.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct RenderPipelineStatus {
    /// State of the pipeline.
    pub state: RenderPipelineState,
    /// The effective overrides of the active camera, including optional
    /// depth-of-field and motion-blur settings when authored.
    pub overrides: BTreeMap<String, bool>,
    /// Registered features in execution order with their state in the view.
    pub features: Vec<RenderFeatureView>,
    /// Override names that match no registered feature.
    pub unknown_overrides: Vec<String>,
    /// Built-in mesh draws, instanced draw calls and instances of the frame.
    pub draws: u64,
    /// Draw calls of the frame.
    pub draw_calls: u64,
    /// Instances drawn.
    pub instances: u64,
}

/// Host-written render pipeline status (sibling of [`UpscalerControl`](crate::rendering3d::UpscalerControl)).
#[derive(bevy_ecs::prelude::Resource, Clone, Debug, Default)]
pub struct RenderPipelineControl {
    /// The latest status.
    pub status: RenderPipelineStatus,
}
