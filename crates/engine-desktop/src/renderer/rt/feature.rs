//! The `engine.rt.*` pipeline features.

use super::Effect;
use super::passes::Passes;
use super::shared::{Shared, lock};
use engine_render_pipeline::{
    FeatureContext, FeatureDescriptor, FeatureNeeds, FeatureSetup, PipelineFeature, Stage, ViewId,
    names,
};
use std::sync::{Arc, Mutex};

/// One `engine.rt.*` feature.
pub(super) struct RtFeature {
    pub(super) effect: Effect,
    pub(super) shared: Arc<Mutex<Shared>>,
}

impl PipelineFeature for RtFeature {
    fn reset_history(&mut self, view: ViewId) {
        if let Some(targets) = lock(&self.shared).views.get_mut(&view) {
            for denoiser in targets.denoisers.iter_mut().flatten() {
                denoiser.reset();
            }
        }
    }

    fn finish_scene(&mut self, view: ViewId, _evaluation_id: u64) {
        if let Some(targets) = lock(&self.shared).views.get_mut(&view) {
            for denoiser in targets.denoisers.iter_mut().flatten() {
                denoiser.finish_scene();
            }
        }
    }

    fn forget_view(&mut self, view: ViewId) {
        lock(&self.shared).views.remove(&view);
    }

    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(self.effect.feature(), Stage::Prepass)
            .after(names::NORMALS)
            .after(names::MOTION)
            .after(names::RT_GUIDES)
            .disabled_by_default()
            .needs(FeatureNeeds {
                normals: true,
                motion: true,
                screen_lighting: true,
            })
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> engine_render_pipeline::BoxResult<()> {
        let mut shared = lock(&self.shared);
        if shared.passes.is_none() {
            shared.passes = Some(Passes::new(&setup.gpu.device)?);
        }
        Ok(())
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> engine_render_pipeline::BoxResult<()> {
        Ok(lock(&self.shared).encode(self.effect, ctx)?)
    }
}
