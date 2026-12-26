//! One effect's Prepass work: the RT G-buffer, then the trace or the raster
//! fallback.

use super::passes::{Params, ViewTargets, dispatch};
use super::shared::Shared;
use super::trace::TraceRequest;
use super::{Effect, SSAO_SAMPLES};
use crate::error::{Context, Result};
use engine_render_pipeline::FeatureContext;

impl Shared {
    pub(super) fn encode(&mut self, effect: Effect, ctx: &mut FeatureContext<'_>) -> Result<()> {
        let index = effect as usize;
        self.outcomes[index].ran = true;
        let Some(frame) = self.frame.clone() else {
            self.outcomes[index].reason = Some("the host supplied no RT frame inputs".into());
            return Ok(());
        };
        let device = ctx.gpu.device.clone();
        let size = ctx.render_size();
        let view = ctx.view.clone();
        let depth = ctx.depth()?.view.clone();
        let normals = ctx.normals().map(|t| t.view.clone());
        let guides = ctx
            .rt_guides()
            .map(|guides| guides.each_ref().map(|target| target.texture.clone()));
        let motion = ctx.motion().map(|t| t.view.clone());
        let screen = ctx
            .screen_lighting()
            .map(|s| s.targets().map(|t| t.view.clone()));
        let (Some(normals), Some(motion), Some(screen)) = (normals, motion, screen) else {
            self.outcomes[index].reason =
                Some("the pipeline produced no normals, motion or screen-lighting targets".into());
            return Ok(());
        };
        let passes = self.passes.as_ref().context("RT passes not prepared")?;
        let targets = self
            .views
            .entry(view.id)
            .or_insert_with(|| ViewTargets::new(&device, size));
        if targets.size != size {
            *targets = ViewTargets::new(&device, size);
        }
        // The RT G-buffer, once per view and frame.
        if targets.gbuffer_serial != Some(frame.serial) {
            targets.gbuffer_serial = Some(frame.serial);
            let params = Params {
                matrix: view.jittered_clip_from_world().inverse().to_cols_array_2d(),
                view_from_world: view.view_from_world().to_cols_array_2d(),
                size: [size[0], size[1], 0, 0],
                values: [0.0; 4],
            };
            dispatch(
                &device,
                ctx.encoder,
                &passes.gbuffer,
                &[(0, &depth), (1, &normals), (2, &targets.position.view)],
                &params,
                size,
            );
        }
        let blocker = self.hardware_blocker();
        let traced = match blocker {
            Some(reason) => Err(reason),
            None => self.trace(
                ctx.encoder,
                &TraceRequest {
                    effect,
                    frame: &frame,
                    view: &view,
                    normals: &normals,
                    guides: guides.as_ref(),
                    motion: &motion,
                    screen: &screen,
                },
            ),
        };
        let outcome = &mut self.outcomes[index];
        match traced {
            Ok(denoised) => {
                outcome.traced = true;
                outcome.denoised = denoised;
            }
            Err(reason) => {
                outcome.reason = Some(format!("{reason}; using the raster fallback"));
                if effect == Effect::Ao {
                    #[allow(clippy::expect_used)] // Invariant: passes were checked above.
                    let passes = self.passes.as_ref().expect("checked above");
                    let targets = &self.views[&view.id];
                    let s = &frame.settings.ambient_occlusion;
                    let params = Params {
                        matrix: view.jittered_clip_from_world().to_cols_array_2d(),
                        view_from_world: view.view_from_world().to_cols_array_2d(),
                        size: [size[0], size[1], SSAO_SAMPLES, frame.serial as u32],
                        values: [s.radius, (0.02 * s.radius).max(s.normal_bias), 0.0, 0.0],
                    };
                    dispatch(
                        &device,
                        ctx.encoder,
                        &passes.ssao,
                        &[(4, &targets.position.view), (5, &normals), (6, &screen[1])],
                        &params,
                        size,
                    );
                }
            }
        }
        Ok(())
    }
}
