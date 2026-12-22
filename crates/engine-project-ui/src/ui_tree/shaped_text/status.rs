//! Reported text rendering state (coverage or SDF, and why) and cache counters.
use super::EngineTextBackend;
use crate::{
    content::FontAtlasMode,
    ui_tree::gpu::{UiFeatureState, UiGpuFeature, UiGpuQueue},
};
use serde::Serialize;
use std::sync::{PoisonError, atomic::Ordering};

/// Which glyph pipeline draws text right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextRenderState {
    /// Every family uses (and gets) a coverage atlas.
    Coverage,
    /// SDF was requested and every SDF path draws it on the GPU from an SDF atlas.
    Sdf,
    /// SDF was requested and at least one path in use (see [`TextRenderStatus::screen`]
    /// and [`TextRenderStatus::world`]) is served by a coverage atlas.
    SdfFallback,
}

/// One SDF drawing path: screen UI text (`ui.sdf_text`) or world text
/// (`ui.world`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SdfPathStatus {
    /// How the path draws SDF text.
    pub state: UiFeatureState,
    /// Why the path uses a coverage atlas, when `state` is `fallback`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Reported text rendering mode, in the style of `UpscalerStatus`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TextRenderStatus {
    /// `Sdf` when any family requests it.
    pub requested: FontAtlasMode,
    /// The mode in effect.
    pub state: TextRenderState,
    /// Families that requested SDF.
    pub sdf_families: Vec<String>,
    /// World-text draws that asked for SDF since the backend was created.
    pub sdf_requests: u64,
    /// SDF layouts handed to the GPU features since the backend was created.
    pub sdf_gpu_layouts: u64,
    /// Screen UI text of SDF families (`ui.sdf_text`, Overlay stage).
    pub screen: SdfPathStatus,
    /// `engine.WorldText` with `atlas: "sdf"` (`ui.world`, Transparent stage).
    pub world: SdfPathStatus,
    /// Why SDF requests are served by a coverage atlas (the reasons of the
    /// paths in use that are in fallback), when `state` is `sdf_fallback`. A path
    /// nothing requested SDF on is still reported in `screen` / `world`, but does
    /// not make the state a fallback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

/// Cache and upload counters, for tests and telemetry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct UiTextStats {
    /// Atlas page snapshots published (each one is a renderer upload).
    pub texture_uploads: u64,
    /// Atlas pages in use.
    pub atlas_pages: usize,
    /// Glyphs cached.
    pub cached_glyphs: usize,
    /// Cache entries evicted.
    pub evictions: u64,
    /// Layouts cached.
    pub cached_layouts: usize,
    /// Font families loaded.
    pub families: usize,
    /// Font faces loaded.
    pub faces: usize,
}
impl EngineTextBackend {
    /// Connect the status to the runtime's UI GPU queue, which knows whether
    /// the `ui.sdf_text` and `ui.world` render features are registered and
    /// prepared on a renderer.
    pub fn attach_gpu(&self, queue: UiGpuQueue) {
        *self.gpu.lock().unwrap_or_else(PoisonError::into_inner) = Some(queue);
    }

    /// Whether SDF is requested and what actually draws it: `Sdf` when every
    /// path in use draws from an SDF atlas on the GPU, otherwise `SdfFallback` with
    /// the precise reason per path (feature not registered, not prepared by a
    /// wgpu renderer, disabled for the camera, or no 3D camera for world text).
    pub fn render_status(&self) -> TextRenderStatus {
        let sdf: Vec<String> = self
            .families
            .values()
            .filter(|f| f.atlas == FontAtlasMode::Sdf)
            .map(|f| f.name.clone())
            .collect();
        let sdf_requests = self.sdf_requests.load(Ordering::Relaxed);
        let requested = !sdf.is_empty() || sdf_requests > 0;
        let queue = self
            .gpu
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_default();
        let path = |feature| {
            let (state, reason) = queue.state_of(feature);
            SdfPathStatus { state, reason }
        };
        let (screen, world) = (path(UiGpuFeature::SdfText), path(UiGpuFeature::World));
        // A path only counts when something asks it for SDF: screen text of an SDF family
        // uses `screen`, world text that asked for SDF uses `world`. A missing 3D camera
        // must not make screen-only SDF text look like a fallback.
        let used = [(!sdf.is_empty(), &screen), (sdf_requests > 0, &world)];
        let failing = || {
            used.iter()
                .filter(|(used, path)| *used && path.state != UiFeatureState::Gpu)
        };
        let active = failing().next().is_none();
        let reasons: Vec<&str> = failing().filter_map(|(_, p)| p.reason.as_deref()).collect();
        TextRenderStatus {
            requested: if requested {
                FontAtlasMode::Sdf
            } else {
                FontAtlasMode::Coverage
            },
            state: match (requested, active) {
                (false, _) => TextRenderState::Coverage,
                (true, true) => TextRenderState::Sdf,
                (true, false) => TextRenderState::SdfFallback,
            },
            sdf_families: sdf,
            sdf_requests,
            sdf_gpu_layouts: self.sdf_gpu_layouts.load(Ordering::Relaxed),
            fallback_reason: (requested && !active).then(|| reasons.join("; ")),
            screen,
            world,
        }
    }

    /// Record that a draw asked for SDF (reported by [`Self::render_status`]).
    pub(crate) fn note_sdf_request(&self) {
        self.sdf_requests.fetch_add(1, Ordering::Relaxed);
    }
}
