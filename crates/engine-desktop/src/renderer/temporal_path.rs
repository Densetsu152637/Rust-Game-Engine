//! The native temporal resolve path of [`GpuRenderer`]: the scene renders at
//! the preset's render size and `effects.temporal_resolve` upscales it.

use super::{
    GpuRenderer, RenderStats, UpscaleOwner, jitter_offset, jitter_phase_count, post_effects,
    scene3d, upscale,
};
use crate::error::{Context, Result};
use engine_core::bevy_ecs::world::World;
use engine_project::rendering3d::{SceneRenderFrame, UpscalerBackend, UpscalerSettings};
use engine_render_pipeline::{Activity, ViewId};
use engine_render_post_effects::{TEMPORAL_RESOLVE_FEATURE, TemporalResolveSettings};

impl GpuRenderer {
    /// The native temporal resolve: the scene renders at the preset's render
    /// size with the host's Halton jitter, and `effects.temporal_resolve` owns
    /// the Upscale stage (consuming colour, depth and motion, reprojecting its
    /// per-view history) before post-processing, the output operator and the
    /// 2D overlay. `dlss_reason` is why DLSS did not run for `auto_temporal`.
    pub(super) fn render_temporal(
        &mut self,
        frame: &SceneRenderFrame,
        target: &wgpu::TextureView,
        world: Option<&World>,
        request: UpscalerSettings,
        dlss_reason: Option<String>,
    ) -> Result<RenderStats> {
        let camera = frame
            .camera3d
            .as_ref()
            .context("a temporal frame needs a Camera3D")?;
        let viewport = self
            .sprites
            .scene_viewport(frame, (self.info.width, self.info.height))?;
        let output = [viewport.width, viewport.height];
        let render = request.quality.native_render_size(output);
        let sizes = Some((render, output));
        // Cuts, projection changes and any size or render-scale change break
        // the history; the pipeline and the resolve also guard sizes themselves.
        let reset = self.upscaler.history.needs_reset(camera)
            | std::mem::take(&mut self.native_reset)
            | (self.upscaler.native_sizes != sizes);
        if reset {
            self.upscaler.history.restart_sequence();
        }
        let mut view = scene3d::camera_view(camera, ViewId::MAIN, render, output)?;
        view.jitter = jitter_offset(
            self.upscaler.history.frame(),
            jitter_phase_count(render, output),
        );
        view.reset_history = reset;
        view.host_needs.motion = true;
        let output_target = self.output_target(target, viewport);
        let prior_scene_id = self
            .scene
            .as_ref()
            .and_then(|scene| scene.committed_scene_id(ViewId::MAIN));
        let drawn = self.draw_3d(
            frame,
            view,
            &output_target,
            world,
            true,
            UpscaleOwner::Temporal(TemporalResolveSettings::for_sizes(render, output)),
        );
        let committed = self
            .scene
            .as_ref()
            .and_then(|scene| scene.committed_scene_id(ViewId::MAIN))
            != prior_scene_id;
        let (report, stats) = match drawn {
            Ok(drawn) => drawn,
            Err(error) => {
                if committed {
                    self.finish_temporal(camera, sizes, reset);
                } else {
                    // The pipeline discarded the attempt and resets the next one.
                    self.upscaler.history.request_reset();
                    self.upscaler.native_sizes = None;
                }
                return Err(error);
            }
        };
        let ran = report
            .features
            .states
            .iter()
            .any(|f| f.name == TEMPORAL_RESOLVE_FEATURE && f.activity == Activity::Ran);
        if !ran || report.aborted {
            self.upscaler.history.request_reset();
            self.upscaler.fallback(
                request,
                "the native temporal resolve did not run for this frame",
            );
            // The draw still switched spatial AA off for the resolve.
            self.upscaler
                .set_spatial_aa_skipped(post_effects::spatial_aa_requested(&camera.camera));
            return Ok(stats);
        }
        self.finish_temporal(camera, sizes, reset);
        self.upscaler.active(
            request,
            upscale::ActiveFrame {
                backend: UpscalerBackend::NativeTemporal,
                render_size: render,
                output_size: output,
                adapter: self.gpu.adapter.get_info().name,
                spatial_aa_skipped: post_effects::spatial_aa_requested(&camera.camera),
                note: dlss_reason,
            },
        );
        Ok(stats)
    }

    /// Record a committed native temporal frame in the host bookkeeping.
    fn finish_temporal(
        &mut self,
        camera: &engine_project::rendering3d::CameraInstance3D,
        sizes: Option<([u32; 2], [u32; 2])>,
        reset: bool,
    ) {
        self.upscaler.evaluated += 1;
        if reset {
            self.upscaler.resets += 1;
        }
        self.upscaler.history.commit(camera);
        self.upscaler.native_sizes = sizes;
    }
}
