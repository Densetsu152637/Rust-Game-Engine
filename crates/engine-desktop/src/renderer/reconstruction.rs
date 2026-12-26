//! Ray Reconstruction replaces both the per-effect denoisers and SR.
//! The RT prepass exports guides once. Opaque lighting combines raw signals
//! into the HDR image consumed at the pipeline's pre-HUD upscale hook.

use super::super_resolution::evaluation_delta_ms;
use super::upscale::{ActiveFrame, dlss_stage::quality};
use super::{
    GpuRenderer, RenderStats, UpscaleOwner, jitter_offset, jitter_phase_count, post_effects,
    scene3d,
};
use crate::GpuContext;
use crate::dlss::DeviceSupport;
use crate::error::{Context, Result, ensure};
use engine_core::bevy_ecs::world::World;
use engine_dlss::{Frame, RayReconstruction, ReconstructionFrame, SessionOptions};
use engine_project::rendering3d::{
    CameraInstance3D, SceneRenderFrame, UpscalerBackend, UpscalerQuality, UpscalerSettings,
};
use engine_render_pipeline::{
    DepthExport, HostUpscale, OutputTarget, SceneTextures, ViewData, ViewId,
};
use engine_render_rt::ReconstructionObserver;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub(super) struct Stage {
    session: RayReconstruction,
    quality: UpscalerQuality,
    last: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GuideKey {
    view: u64,
    frame: u64,
    size: [u32; 2],
}

impl GuideKey {
    fn matches(self, view: u64, frame: u64, size: [u32; 2]) -> bool {
        self == Self { view, frame, size }
    }

    fn capture(
        self,
        session: &RayReconstruction,
        ready: Arc<AtomicBool>,
    ) -> ReconstructionObserver {
        let [_, _, _, diffuse, specular, normal] = session.inputs();
        let destinations = [diffuse, specular, normal].map(|v| v.texture().clone());
        Box::new(move |encoder, signal| {
            // Trace supplies only compatible guides from successful hardware
            // kernels. Every signal in this evaluation shares these textures.
            let current = self.matches(signal.view, signal.frame, signal.size);
            if !current || ready.load(Ordering::Relaxed) {
                return;
            }
            let sources = [signal.diffuse, signal.specular, signal.normal_roughness];
            for (source, target) in sources.into_iter().zip(&destinations) {
                encoder.copy_texture_to_texture(
                    source.as_image_copy(),
                    target.as_image_copy(),
                    source.size(),
                );
            }
            ready.store(true, Ordering::Relaxed);
        })
    }
}

impl Stage {
    fn inputs(&self, view: &ViewData, now: Instant) -> ReconstructionFrame {
        ReconstructionFrame {
            frame: Frame {
                jitter: view.jitter,
                motion_scale: [1.0, 1.0],
                delta_ms: evaluation_delta_ms(self.last, now),
                reset: view.reset_history,
            },
            world_to_view: view.view_from_world().transpose().to_cols_array(),
            view_to_clip: view.clip_from_view.transpose().to_cols_array(),
        }
    }

    fn evaluate(
        &mut self,
        gpu: &GpuContext,
        scene: &SceneTextures<'_>,
        export: &DepthExport,
        mut inputs: ReconstructionFrame,
    ) -> std::result::Result<HostUpscale, String> {
        let status = self.session.status();
        if scene.render_size != status.render_size || scene.output_size != status.output_size {
            return Err("Ray Reconstruction scene dimensions changed".into());
        }
        let motion = scene.motion.ok_or("Ray Reconstruction requires motion")?;
        let [color, depth, vectors, ..] = self.session.inputs();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for (source, target) in [(&scene.hdr.texture, color), (&motion.texture, vectors)] {
            encoder.copy_texture_to_texture(
                source.as_image_copy(),
                target.texture().as_image_copy(),
                source.size(),
            );
        }
        export.encode(&gpu.device, &mut encoder, &scene.depth.view, depth);
        gpu.queue.submit([encoder.finish()]);
        inputs.frame.reset = scene.reset_history;
        self.session
            .evaluate(inputs)
            .map_err(|e| format!("Ray Reconstruction evaluation failed: {e}"))?;
        Ok(HostUpscale::Upscaled(self.session.output().clone()))
    }
}

impl GpuRenderer {
    #[allow(unreachable_code, unused_variables)] // Uninhabited without the SDK.
    fn reconstruction_stage(
        &mut self,
        requested: UpscalerQuality,
        output_size: [u32; 2],
    ) -> std::result::Result<Stage, String> {
        if let Some(stage) = self.upscaler.reconstruction.take()
            && stage.quality == requested
            && stage.session.status().output_size == output_size
        {
            return Ok(stage);
        }
        let DeviceSupport::Ready(paths) = &self.upscaler.device.0 else {
            return Err("Ray Reconstruction device unavailable".into());
        };
        let options = SessionOptions {
            project_id: paths.project_id.clone(),
            runtime_dir: paths.runtime_dir.clone(),
            log_dir: paths.log_dir.clone(),
            output_size,
            quality: quality(requested),
        };
        let session = RayReconstruction::new(&self.gpu.device, &self.gpu.queue, options)
            .map_err(|e| format!("Ray Reconstruction setup failed: {e}"))?;
        Ok(Stage {
            session,
            quality: requested,
            last: None,
        })
    }

    #[allow(unreachable_code, unused_variables)] // Uninhabited without the SDK.
    pub(super) fn reconstruct(
        &mut self,
        frame: &SceneRenderFrame,
        target: &OutputTarget,
        world: Option<&World>,
        request: UpscalerSettings,
    ) -> Result<Option<RenderStats>> {
        let camera = frame.camera3d.as_ref().context("RR requires a camera")?;
        let output = target.viewport.size();
        let lighting = frame
            .ray_tracing
            .as_ref()
            .is_some_and(|rt| rt.any_enabled());
        if !lighting {
            self.upscaler
                .fallback(request, "Ray Reconstruction requires active RT lighting");
            return Ok(None);
        }
        let mut stage = match self.reconstruction_stage(request.quality, output) {
            Ok(stage) => stage,
            Err(reason) => {
                self.upscaler.remember_failure(request, output, &reason);
                self.upscaler.fallback(request, &reason);
                return Ok(None);
            }
        };
        let render = stage.session.status().render_size;
        let mut view = scene3d::camera_view(camera, ViewId::MAIN, render, output)?;
        view.reset_history = stage.last.is_none()
            || self.upscaler.status().backend != Some(UpscalerBackend::DlssRr)
            || self.upscaler.history.needs_reset(camera);
        if view.reset_history {
            self.upscaler.history.restart_sequence();
        }
        view.jitter = jitter_offset(
            self.upscaler.history.frame(),
            jitter_phase_count(render, output),
        );
        view.host_needs.motion = true;
        let now = Instant::now();
        let inputs = stage.inputs(&view, now);
        let export = self.depth_export()?;
        let key = GuideKey {
            view: view.id.0,
            frame: self.rt.next_serial(),
            size: render,
        };
        let ready = Arc::new(AtomicBool::new(false));
        self.rt
            .reconstruct(Some(key.capture(&stage.session, ready.clone())));
        let mut failed = None;
        let mut hook = |gpu: &GpuContext, scene: &SceneTextures<'_>| {
            if !ready.load(Ordering::Relaxed) {
                let reason = "Ray Reconstruction requires a current RT trace and guides";
                failed = Some(reason.into());
                return Ok(HostUpscale::Abort);
            }
            match stage.evaluate(gpu, scene, &export, inputs) {
                Ok(result) => Ok(result),
                Err(reason) => {
                    failed = Some(reason);
                    Ok(HostUpscale::Abort)
                }
            }
        };
        let prior_scene_id = self.committed_main_scene_id();
        let drawn = self.draw_3d(
            frame,
            view,
            target,
            world,
            true,
            UpscaleOwner::Hook(&mut hook),
        );
        self.rt.reconstruct(None);
        // Presentation can fail after the scene commits. Keep NGX and the
        // pipeline on the same history even when propagating that failure.
        let committed = self.committed_main_scene_id() != prior_scene_id;
        if committed && failed.is_none() {
            stage.last = Some(now);
            self.commit_reconstruction(stage, camera);
        } else {
            self.upscaler.history.request_reset();
        }
        let (report, stats) = drawn?;
        if let Some(reason) = failed {
            if ready.load(Ordering::Relaxed) {
                self.upscaler.remember_failure(request, output, &reason);
            }
            self.upscaler.fallback(request, &reason);
            return Ok(None);
        }
        ensure!(!report.aborted, "frame aborted without an RR failure");
        Ok(Some(stats))
    }

    #[allow(unreachable_code, unused_variables)] // Uninhabited without the SDK.
    fn commit_reconstruction(&mut self, stage: Stage, camera: &CameraInstance3D) {
        let status = stage.session.status();
        let active = ActiveFrame {
            backend: UpscalerBackend::DlssRr,
            render_size: status.render_size,
            output_size: status.output_size,
            adapter: status.device_name.clone(),
            spatial_aa_skipped: post_effects::spatial_aa_requested(&camera.camera),
            note: None,
        };
        self.upscaler.evaluated += 1;
        self.upscaler.resets += u64::from(stage.session.last_reset() == Some(true));
        self.upscaler.history.commit(camera);
        self.upscaler.active(camera.camera.upscaler, active);
        self.upscaler.reconstruction = Some(stage);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guides_belong_to_one_view_evaluation_and_extent() {
        let key = GuideKey {
            view: 7,
            frame: 23,
            size: [960, 540],
        };
        assert!(key.matches(7, 23, [960, 540]));
        assert!(!key.matches(7, 22, [960, 540]));
        assert!(!key.matches(8, 23, [960, 540]));
        assert!(!key.matches(7, 23, [540, 960]));
    }
}
