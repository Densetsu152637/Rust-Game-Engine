//! The DLSS Super Resolution path of [`GpuRenderer`]: the scene renders at the
//! NGX render size and the evaluated result finishes the frame.

#[cfg(feature = "dlss")]
use super::upscale::{self, dlss_stage::DlssStage};
use super::{GpuRenderer, RenderStats};
#[cfg(feature = "dlss")]
use super::{UpscaleOwner, jitter_offset, jitter_phase_count, post_effects, scene3d};
use crate::error::Result;
#[cfg(feature = "dlss")]
use crate::{
    GpuContext,
    error::{Context, ensure},
};
use engine_core::bevy_ecs::world::World;
#[cfg(feature = "dlss")]
use engine_project::rendering3d::{CameraInstance3D, UpscalerBackend, UpscalerQuality};
use engine_project::rendering3d::{SceneRenderFrame, UpscalerSettings};
#[cfg(feature = "dlss")]
use engine_render_pipeline::{
    DepthExport, HostUpscale, OutputTarget, Presentation, SceneTextures, ViewId,
};
#[cfg(feature = "dlss")]
use std::{sync::Arc, time::Instant};

/// A super-resolved frame: its stats and SR jitter (render pixels).
#[cfg(feature = "dlss")]
pub(super) struct SrScene {
    pub(super) stats: RenderStats,
    pub(super) jitter: [f32; 2],
}

/// The inputs of one [`GpuRenderer::super_resolve`] call.
#[cfg(feature = "dlss")]
pub(super) struct SuperResolveOptions<'a> {
    pub(super) frame: &'a SceneRenderFrame,
    /// The camera's upscaler request.
    pub(super) request: UpscalerSettings,
    /// Where the finished frame goes; its viewport is the SR output size.
    pub(super) output_target: &'a OutputTarget,
    pub(super) world: Option<&'a World>,
    /// Draw 2D sprites/UI over the output.
    pub(super) sprites: bool,
    /// Frame generation's render-size depth (`R32Float` view) and motion
    /// (`Rg16Float` texture), filled from this frame's scene when given.
    pub(super) fg_inputs: Option<(wgpu::TextureView, wgpu::Texture)>,
}

/// The stage's SR session with the (quality, output size) it was created for.
#[cfg(feature = "dlss")]
type SrSession = ((UpscalerQuality, [u32; 2]), engine_dlss::Session);

/// State the host upscale hook needs to feed and evaluate one SR frame.
#[cfg(feature = "dlss")]
struct SrEvaluation<'s> {
    session: &'s mut engine_dlss::Session,
    depth_export: Arc<DepthExport>,
    fg_inputs: Option<(wgpu::TextureView, wgpu::Texture)>,
    jitter: [f32; 2],
    delta_ms: f32,
    /// Why the evaluation failed, if it did.
    failure: Option<String>,
    /// The pipeline's history reset flag for this frame.
    effective_reset: bool,
}

#[cfg(feature = "dlss")]
impl SrEvaluation<'_> {
    /// Copy colour, depth and motion into the NGX inputs (and the frame
    /// generation inputs when requested), then evaluate. A failed evaluation
    /// is recorded in `failure` and aborts the frame.
    #[allow(unreachable_code, unused_variables)] // uninhabited without the SDK
    fn encode(&mut self, gpu: &GpuContext, scene: &SceneTextures<'_>) -> Result<HostUpscale> {
        self.effective_reset = scene.reset_history;
        let motion = scene
            .motion
            .context("the SR view requests motion vectors")?;
        let [color, depth, motion_input] = self.session.inputs().map(Clone::clone);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(
            scene.hdr.texture.as_image_copy(),
            color.texture().as_image_copy(),
            scene.hdr.texture.size(),
        );
        self.depth_export
            .encode(&gpu.device, &mut encoder, &scene.depth.view, &depth);
        encoder.copy_texture_to_texture(
            motion.texture.as_image_copy(),
            motion_input.texture().as_image_copy(),
            motion.texture.size(),
        );
        if let Some((fg_depth, fg_motion)) = &self.fg_inputs {
            self.depth_export
                .encode(&gpu.device, &mut encoder, &scene.depth.view, fg_depth);
            encoder.copy_texture_to_texture(
                motion.texture.as_image_copy(),
                fg_motion.as_image_copy(),
                motion.texture.size(),
            );
        }
        gpu.queue.submit([encoder.finish()]);
        if let Err(error) = self.session.evaluate(engine_dlss::Frame {
            jitter: self.jitter,
            motion_scale: [1.0, 1.0],
            reset: scene.reset_history,
            delta_ms: self.delta_ms,
        }) {
            self.failure = Some(format!("DLSS evaluation failed: {error}"));
            return Ok(HostUpscale::Abort);
        }
        Ok(HostUpscale::Upscaled(self.session.output().clone()))
    }
}

impl GpuRenderer {
    /// `Ok(None)`: the request could not run; the status holds the fallback
    /// reason and the caller renders natively. Invalid frame data is an error,
    /// exactly as on the native path.
    #[cfg(not(feature = "dlss"))]
    pub(super) fn render_upscaled(
        &mut self,
        _: &SceneRenderFrame,
        _: &wgpu::TextureView,
        _: Option<&World>,
        request: UpscalerSettings,
    ) -> Result<Option<RenderStats>> {
        let reason = self.upscaler.precheck(request, [0, 0]).unwrap_or_default();
        self.upscaler.fallback(request, &reason);
        Ok(None)
    }

    #[cfg(feature = "dlss")]
    pub(super) fn render_upscaled(
        &mut self,
        frame: &SceneRenderFrame,
        target: &wgpu::TextureView,
        world: Option<&World>,
        request: UpscalerSettings,
    ) -> Result<Option<RenderStats>> {
        let viewport = self
            .sprites
            .scene_viewport(frame, (self.info.width, self.info.height))?;
        let output = [viewport.width, viewport.height];
        if let Some(reason) = self.upscaler.precheck(request, output) {
            self.upscaler.fallback(request, &reason);
            return Ok(None);
        }
        let output_target = self.output_target(target, viewport);
        if let crate::dlss::DeviceSupport::Ready(paths) = &self.upscaler.device.0
            && paths.ray_reconstruction
        {
            return self.reconstruct(frame, &output_target, world, request);
        }
        let mut stage = self.take_stage();
        let result = self.super_resolve(
            &mut stage,
            SuperResolveOptions {
                frame,
                request,
                output_target: &output_target,
                world,
                sprites: true,
                fg_inputs: None,
            },
        );
        self.upscaler.dlss = Some(stage);
        result.map(|scene| scene.map(|scene| scene.stats))
    }

    /// The shared NGX stage, created on first use (callers checked the device).
    #[cfg(feature = "dlss")]
    pub(super) fn take_stage(&mut self) -> DlssStage {
        use crate::dlss::DeviceSupport;
        match (self.upscaler.dlss.take(), &self.upscaler.device.0) {
            (Some(stage), _) => stage,
            (None, DeviceSupport::Ready(paths)) => DlssStage::new(&self.gpu.device, paths.clone()),
            (None, _) => unreachable!("prechecks accept only a ready device"),
        }
    }

    /// The depth exporter, created on first use.
    #[cfg(feature = "dlss")]
    pub(super) fn depth_export(&mut self) -> Result<Arc<engine_render_pipeline::DepthExport>> {
        if self.depth_export.is_none() {
            self.depth_export = Some(Arc::new(engine_render_pipeline::DepthExport::new(
                &self.gpu.device,
            )?));
        }
        #[allow(clippy::expect_used)] // Invariant: filled above.
        let export = self.depth_export.clone().expect("created above");
        Ok(export)
    }

    /// Render the 3D scene at the NGX render size with jitter, evaluate
    /// Super Resolution on the HDR colour, depth and motion, and finish the
    /// frame (post, output, overlays) from the upscaled HDR into the output
    /// target. `Ok(None)` records the SR fallback reason (session setup or a
    /// failed evaluation, which drops the poisoned session); the caller then
    /// renders natively.
    #[cfg(feature = "dlss")]
    #[allow(unreachable_code, unused_variables)] // uninhabited without the SDK
    pub(super) fn super_resolve(
        &mut self,
        stage: &mut DlssStage,
        options: SuperResolveOptions<'_>,
    ) -> Result<Option<SrScene>> {
        let SuperResolveOptions {
            frame,
            request,
            output_target,
            world,
            sprites,
            fg_inputs,
        } = options;
        let camera = frame
            .camera3d
            .as_ref()
            .context("an upscaled frame requires a Camera3D")?;
        let output = output_target.viewport.size();
        let camera_spatial_aa = post_effects::spatial_aa_requested(&camera.camera);
        let Some((key, mut session)) = self.take_sr_session(stage, request, output) else {
            return Ok(None);
        };
        let render = session.status().render_size;
        let reset = self.upscaler.history.needs_reset(camera);
        let jitter = jitter_offset(
            self.upscaler.history.frame(),
            jitter_phase_count(render, output),
        );
        let mut view = scene3d::camera_view(camera, ViewId::MAIN, render, output)?;
        (view.jitter, view.reset_history) = (jitter, reset);
        view.host_needs.motion = true;
        if fg_inputs.is_some() {
            view.presentation = Presentation::SceneOnly;
        }
        let depth_export = self.depth_export()?;
        let now = Instant::now();
        let delta_ms = evaluation_delta_ms(stage.last_evaluation, now);
        let mut evaluation = SrEvaluation {
            session: &mut session,
            depth_export,
            fg_inputs,
            jitter,
            delta_ms,
            failure: None,
            effective_reset: reset,
        };
        let mut hook = |gpu: &GpuContext, scene: &SceneTextures<'_>| -> Result<HostUpscale> {
            evaluation.encode(gpu, scene)
        };
        let prior_scene_id = self.committed_main_scene_id();
        let drawn = self.draw_3d(
            frame,
            view,
            output_target,
            world,
            sprites,
            UpscaleOwner::Hook(&mut hook),
        );
        let SrEvaluation {
            failure,
            effective_reset,
            ..
        } = evaluation;
        let (report, stats) = match drawn {
            Ok(drawn) => drawn,
            Err(error) => {
                let committed = self.committed_main_scene_id() != prior_scene_id;
                if committed && failure.is_none() {
                    let active = dlss_active_frame(&session, render, output, camera_spatial_aa);
                    self.record_sr_frame(stage, camera, request, active, effective_reset, now);
                } else {
                    self.upscaler.history.request_reset();
                }
                stage.session = Some((key, session));
                return Err(error);
            }
        };
        if let Some(reason) = failure {
            // A failed evaluation poisons the session (dropped here); retry only
            // after the request changes, and present this frame natively.
            self.upscaler.remember_failure(request, output, &reason);
            self.upscaler.fallback(request, &reason);
            return Ok(None);
        }
        ensure!(
            !report.aborted,
            "the frame was aborted without an SR failure"
        );
        let active = dlss_active_frame(&session, render, output, camera_spatial_aa);
        stage.session = Some((key, session));
        self.record_sr_frame(stage, camera, request, active, effective_reset, now);
        Ok(Some(SrScene { stats, jitter }))
    }

    /// The pipeline's last committed main-view evaluation.
    #[cfg(feature = "dlss")]
    pub(super) fn committed_main_scene_id(&self) -> Option<u64> {
        self.scene
            .as_ref()
            .and_then(|scene| scene.committed_scene_id(ViewId::MAIN))
    }

    /// Take the stage's SR session for `request`, creating it when needed.
    /// `None`: session setup failed and the fallback reason is recorded.
    #[cfg(feature = "dlss")]
    #[allow(unreachable_code, unused_variables)] // uninhabited without the SDK
    fn take_sr_session(
        &mut self,
        stage: &mut DlssStage,
        request: UpscalerSettings,
        output: [u32; 2],
    ) -> Option<SrSession> {
        let new_session = match stage.ensure_session(
            &self.gpu.device,
            &self.gpu.queue,
            request.quality,
            output,
        ) {
            Ok(new) => new,
            Err(reason) => {
                self.upscaler.remember_failure(request, output, &reason);
                self.upscaler.fallback(request, &reason);
                return None;
            }
        };
        if new_session {
            self.upscaler.history.request_reset();
        }
        self.upscaler.begin_dlss_frame();
        #[allow(clippy::expect_used)] // Invariant: the session was ensured above.
        let session = stage.session.take().expect("session ensured above");
        Some(session)
    }

    /// Record a committed SR frame in the host bookkeeping.
    #[cfg(feature = "dlss")]
    fn record_sr_frame(
        &mut self,
        stage: &mut DlssStage,
        camera: &CameraInstance3D,
        request: UpscalerSettings,
        active: upscale::ActiveFrame,
        reset: bool,
        evaluated_at: Instant,
    ) {
        stage.last_evaluation = Some(evaluated_at);
        self.upscaler.evaluated += 1;
        if reset {
            self.upscaler.resets += 1;
        }
        self.upscaler.history.commit(camera);
        self.upscaler.active(request, active);
    }
}

/// Milliseconds since the last evaluation, clamped to NGX's sane range; one
/// 60 Hz frame before the first.
#[cfg(feature = "dlss")]
pub(super) fn evaluation_delta_ms(last: Option<Instant>, now: Instant) -> f32 {
    last.map_or(1000.0 / 60.0, |last| {
        (now.duration_since(last).as_secs_f32() * 1000.0).clamp(0.1, 1000.0)
    })
}

/// The status facts of a frame `session` super-resolved.
#[cfg(feature = "dlss")]
fn dlss_active_frame(
    session: &engine_dlss::Session,
    render_size: [u32; 2],
    output_size: [u32; 2],
    spatial_aa_skipped: bool,
) -> upscale::ActiveFrame {
    upscale::ActiveFrame {
        backend: UpscalerBackend::DlssSr,
        render_size,
        output_size,
        adapter: session.status().device_name.clone(),
        spatial_aa_skipped,
        note: None,
    }
}
