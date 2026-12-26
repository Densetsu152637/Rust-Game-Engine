//! One real frame through DLSS Frame Generation (SDK builds): prepare the NGX
//! features, render the UI-free scene, evaluate the generated frames and
//! composite the UI over every presentable image.

use super::super_resolution::SuperResolveOptions;
use super::upscale::dlss_stage::{CompositeDraw, DlssStage};
use super::{
    GpuRenderer, PresentationOutput, RenderStats, UpscaleOwner, auto_temporal_framegen_reason,
    camera_matrix, framegen, scene3d, sprite,
};
use crate::GpuContext;
use crate::error::{Context, Result};
use engine_core::bevy_ecs::world::World;
use engine_project::rendering3d::{
    CameraInstance3D, FrameGenerationSettings, Projection3D, SceneRenderFrame, UpscalerMode,
    UpscalerSettings,
};
use engine_render_pipeline::{
    HostUpscale, OutputTarget, Presentation, PresentationInput, SceneTextures, ViewId, Viewport,
};
use glam::Mat4;

/// Camera state of one real frame for NGX and the pipeline history.
struct GenerationView {
    aspect: f32,
    projection: Mat4,
    current_vp: Mat4,
    previous_vp: Mat4,
    /// Whether the host expects the history to restart.
    reset: bool,
}

impl GpuRenderer {
    /// Render `frame` and generate the frames before it with the shared NGX
    /// `stage`. `Ok(None)`: Frame Generation could not run; the fallback reason
    /// is recorded and the caller renders without it.
    #[allow(unreachable_code, unused_variables)] // uninhabited without the SDK
    pub(super) fn generate_with_stage(
        &mut self,
        stage: &mut DlssStage,
        frame: &SceneRenderFrame,
        request: FrameGenerationSettings,
        viewport: crate::PixelRect,
        world: Option<&World>,
    ) -> Result<Option<RenderStats>> {
        let camera = frame
            .camera3d
            .as_ref()
            .context("frame generation requires a Camera3D")?;
        let output = [viewport.width, viewport.height];
        // A missed batch may complete after the real frame. Never reuse its
        // resources or display its flags as part of a newer pair.
        if let Some(fg) = self.framegen.stage.as_mut()
            && fg.pending
        {
            match finish_pair(fg, self.framegen.budget.map(|_| std::time::Instant::now())) {
                Ok(_) if fg.pending => {
                    self.framegen
                        .fallback(request, "previous DLSS-G batch still pending");
                    return Ok(None);
                }
                Err(error) => {
                    self.framegen.fallback(request, &error);
                    return Ok(None);
                }
                Ok(_) => {}
            }
        }
        let (context, session_options) =
            match stage.ensure_context(&self.gpu.device, &self.gpu.queue, output) {
                Ok(context) => context,
                Err(reason) => {
                    self.framegen
                        .remember_failure(request, (output, output), &reason);
                    self.framegen.fallback(request, &reason);
                    return Ok(None);
                }
            };
        // Super Resolution first: it decides the render size of depth/motion.
        let upscale = camera.camera.upscaler;
        let sr_ready = upscale.mode.requests_dlss()
            && self.prepare_generation_upscaler(stage, upscale, output);
        let render = match (&stage.session, sr_ready) {
            (Some((_, session)), true) => session.status().render_size,
            _ => output,
        };
        let sizes = (output, render);
        let Some(new_generator) = self.ensure_generator(context, &session_options, request, sizes)
        else {
            return Ok(None);
        };
        let Some(maximum) = self.check_generation_multiplier(request) else {
            return Ok(None);
        };
        let mut view = self.generation_view(camera, output, new_generator)?;

        // The real frame's scene (super-resolved, or at output size) into
        // the HUD-less colour, with render-size depth/motion for NGX.
        let source = if sr_ready {
            self.super_resolved_source(stage, frame, request, output, world)?
        } else {
            Some(self.native_source(frame, upscale, output, world, view.reset)?)
        };
        let Some((mut stats, jitter)) = source else {
            return Ok(None);
        };

        view.reset = framegen::reset_pair(
            view.reset,
            self.pipeline()?.committed_scene_reset(ViewId::MAIN),
        );
        if view.reset {
            view.previous_vp = view.current_vp;
        }

        let count = request.multiplier - 1;
        let jitter = framegen::generation_jitter(jitter, render);
        let mut generation = generation_frame(camera, &view, jitter, count);
        generation.hdr = self.hdr_frame;
        let (presentable, failure) =
            self.interpolate(stage, frame, world, generation, &mut stats)?;
        let (success, ui_stats) = self.present_generation_source(
            frame,
            world,
            request,
            sizes,
            failure.as_deref(),
            &presentable,
        )?;
        sprite::add_stats(&mut stats, ui_stats);
        // Interpolation failure still presents the already-rendered real frame;
        // keeping the stage's textures avoids a second scene/history advance.
        if !success {
            return Ok(Some(stats));
        }
        if view.reset {
            self.framegen.resets += 1;
        }
        self.framegen.generated += presentable.len() as u64;
        self.framegen.presentable = presentable;
        self.framegen.active(request, maximum);
        Ok(Some(stats))
    }

    /// Queue the UI-free batch, then composite the retained real image while
    /// the GPU works. Only confirmed slots reach the generated overlay pass.
    fn interpolate(
        &mut self,
        stage: &mut DlssStage,
        frame: &SceneRenderFrame,
        world: Option<&World>,
        generation: engine_dlss::GenerationFrame,
        stats: &mut RenderStats,
    ) -> Result<(Vec<usize>, Option<String>)> {
        let fg = self.framegen.stage.as_mut().context("missing generator")?;
        // Keep four display peaks of headroom for the final highlight rolloff.
        // The real frame always uses the original, unscaled HUD-less image.
        let range = self.hdr.as_ref().map(|hdr| 4.0 * hdr.settings.headroom());
        if let Some(range) = range {
            scale_hdr(&self.gpu, stage, fg, None, range);
        }
        let submitted = submit_pair(fg, generation);
        let start = std::time::Instant::now();
        self.framegen.submitted = Some(start);
        let deadline = self.framegen.budget.map(|budget| start + budget);
        let size = fg.output;
        let target = OutputTarget {
            view: fg.backbuffer.view.clone(),
            format: fg.view_format,
            size,
            viewport: Viewport::full(size),
        };
        let source = fg.hudless.view.clone();
        let real = PresentationOutput {
            source: PresentationInput {
                view: &source,
                size,
            },
            target: &target,
        };
        sprite::add_stats(stats, self.composite_presentations(frame, &[real], world)?);
        let fg = self.framegen.stage.as_mut().context("missing generator")?;
        match submitted.and_then(|()| finish_pair(fg, deadline)) {
            Ok(slots) => {
                if let Some(range) = range {
                    for &slot in &slots {
                        scale_hdr(&self.gpu, stage, fg, Some(slot), range);
                    }
                }
                Ok((slots, None))
            }
            Err(error) => {
                fg.poisoned = true;
                Ok((Vec::new(), Some(error)))
            }
        }
    }

    /// Whether Super Resolution runs for the generated path's real frame; a
    /// request that cannot run records its fallback reason.
    fn prepare_generation_upscaler(
        &mut self,
        stage: &mut DlssStage,
        upscale: UpscalerSettings,
        output: [u32; 2],
    ) -> bool {
        if let Some(reason) = self.upscaler.precheck(upscale, output) {
            self.upscaler.fallback(upscale, &reason);
            return false;
        }
        match stage.ensure_session(&self.gpu.device, &self.gpu.queue, upscale.quality, output) {
            Ok(new) => {
                if new {
                    self.upscaler.history.request_reset();
                }
                self.upscaler.begin_dlss_frame();
                true
            }
            Err(reason) => {
                self.upscaler.remember_failure(upscale, output, &reason);
                self.upscaler.fallback(upscale, &reason);
                false
            }
        }
    }

    /// Keep or (re)create the generator for `sizes` (output, render).
    /// `Some(true)`: a new generator; `None`: creation failed and the fallback
    /// reason is recorded.
    #[allow(unreachable_code, unused_variables)] // uninhabited without the SDK
    fn ensure_generator(
        &mut self,
        context: engine_dlss::Context,
        session_options: &engine_dlss::SessionOptions,
        request: FrameGenerationSettings,
        sizes: ([u32; 2], [u32; 2]),
    ) -> Option<bool> {
        let (output, render) = sizes;
        let stale = self
            .framegen
            .stage
            .as_ref()
            .is_none_or(|s| s.poisoned || (s.output, s.render) != sizes);
        if !stale {
            return Some(false);
        }
        self.framegen.stage = None;
        let hdr = self.hdr_frame;
        match framegen::stage::FgStage::new(context, session_options, output, render, hdr) {
            Ok(fg) => {
                self.framegen.stage = Some(fg);
                Some(true)
            }
            Err(reason) => {
                self.framegen.remember_failure(request, sizes, &reason);
                self.framegen.fallback(request, &reason);
                None
            }
        }
    }

    /// The generator's per-real-frame maximum, or `None` (with the fallback
    /// reason recorded) when the requested multiplier exceeds it.
    fn check_generation_multiplier(&mut self, request: FrameGenerationSettings) -> Option<u32> {
        #[allow(clippy::expect_used)] // Invariant: the caller ensured the generator.
        let maximum = self
            .framegen
            .stage
            .as_ref()
            .expect("generator ensured above")
            .generator
            .status()
            .multi_frame_max;
        let count = request.multiplier - 1;
        if count > maximum {
            let reason = format!(
                "{}x frame generation needs {count} generated frames per real frame; NGX reports \
                 at most {maximum} on this GPU",
                request.multiplier
            );
            self.framegen.fallback(request, &reason);
            return None;
        }
        Some(maximum)
    }

    /// The camera matrices of this real frame and the history reset decision.
    fn generation_view(
        &mut self,
        camera: &CameraInstance3D,
        output: [u32; 2],
        new_generator: bool,
    ) -> Result<GenerationView> {
        let now = std::time::Instant::now();
        let reset = new_generator || self.framegen.needs_reset(camera, now);
        let aspect = output[0] as f32 / output[1] as f32;
        let current_vp = camera_matrix(camera, aspect)?;
        let projection = scene3d::camera_projection(camera, aspect)?;
        let previous_vp =
            self.pipeline()?
                .previous_clip_from_world(ViewId::MAIN, current_vp, reset);
        Ok(GenerationView {
            aspect,
            projection,
            current_vp,
            previous_vp,
            reset,
        })
    }

    /// The generator's HUD-less colour target and its depth/motion inputs.
    fn generation_targets(
        &self,
        output: [u32; 2],
    ) -> (OutputTarget, (wgpu::TextureView, wgpu::Texture)) {
        #[allow(clippy::expect_used)] // Invariant: the caller ensured the generator.
        let fg = self.framegen.stage.as_ref().expect("generator");
        let hudless = OutputTarget {
            view: fg.hudless.view.clone(),
            format: fg.view_format,
            size: output,
            viewport: Viewport::full(output),
        };
        (hudless, (fg.depth.1.clone(), fg.motion.0.clone()))
    }

    /// The real frame's scene through Super Resolution: its stats and SR
    /// jitter, or `None` when SR failed and the frame presents natively.
    fn super_resolved_source(
        &mut self,
        stage: &mut DlssStage,
        frame: &SceneRenderFrame,
        request: FrameGenerationSettings,
        output: [u32; 2],
        world: Option<&World>,
    ) -> Result<Option<(RenderStats, [f32; 2])>> {
        let (hudless, fg_inputs) = self.generation_targets(output);
        let upscale = frame
            .camera3d
            .as_ref()
            .context("frame generation requires a Camera3D")?
            .camera
            .upscaler;
        let resolved = self.super_resolve(
            stage,
            SuperResolveOptions {
                frame,
                request: upscale,
                output_target: &hudless,
                world,
                sprites: false,
                fg_inputs: Some(fg_inputs),
            },
        );
        let Some(scene) = (match resolved {
            Ok(scene) => scene,
            Err(error) => {
                self.framegen.request_reset();
                return Err(error);
            }
        }) else {
            // SR failed this frame: generate from a native-resolution scene
            // next frame (SR's failure is sticky); present natively now.
            self.framegen.fallback(
                request,
                "this frame was rendered natively after a Super Resolution failure",
            );
            return Ok(None);
        };
        Ok(Some((scene.stats, scene.jitter)))
    }

    /// The real frame's scene at output size, with depth/motion copied into
    /// the generator's inputs: its stats and a zero jitter.
    fn native_source(
        &mut self,
        frame: &SceneRenderFrame,
        upscale: UpscalerSettings,
        output: [u32; 2],
        world: Option<&World>,
        reset: bool,
    ) -> Result<(RenderStats, [f32; 2])> {
        let (hudless, (fg_depth, fg_motion)) = self.generation_targets(output);
        let camera = frame
            .camera3d
            .as_ref()
            .context("frame generation requires a Camera3D")?;
        self.note_native_source_upscaler(upscale);
        let mut view = scene3d::camera_view(camera, ViewId::MAIN, output, output)?;
        view.reset_history = reset;
        view.host_needs.motion = true;
        view.presentation = Presentation::SceneOnly;
        let depth_export = self.depth_export()?;
        let mut hook = |gpu: &GpuContext, scene: &SceneTextures<'_>| -> Result<HostUpscale> {
            let motion = scene
                .motion
                .context("frame generation requests motion vectors")?;
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            depth_export.encode(&gpu.device, &mut encoder, &scene.depth.view, &fg_depth);
            encoder.copy_texture_to_texture(
                motion.texture.as_image_copy(),
                fg_motion.as_image_copy(),
                motion.texture.size(),
            );
            gpu.queue.submit([encoder.finish()]);
            Ok(HostUpscale::NotHandled)
        };
        let (_, stats) = match self.draw_3d(
            frame,
            view,
            &hudless,
            world,
            false,
            UpscaleOwner::Hook(&mut hook),
        ) {
            Ok(rendered) => rendered,
            Err(error) => {
                self.framegen.request_reset();
                return Err(error);
            }
        };
        Ok((stats, [0.0; 2]))
    }

    /// The upscaler status of a generated-path frame rendered without Super
    /// Resolution. A DLSS-only request keeps the reason already recorded.
    fn note_native_source_upscaler(&mut self, upscale: UpscalerSettings) {
        if !upscale.mode.requests_dlss() {
            if upscale.mode == UpscalerMode::NativeTemporal {
                self.upscaler.fallback(
                    upscale,
                    "the native temporal resolve does not run under DLSS Frame Generation; \
                     the scene rendered natively",
                );
            } else {
                self.upscaler.native(upscale);
            }
        } else if upscale.mode == UpscalerMode::AutoTemporal {
            // Keep the specific reason Super Resolution could not run.
            let reason =
                auto_temporal_framegen_reason(self.upscaler.status().fallback_reason.as_deref());
            self.upscaler.fallback(upscale, &reason);
        }
    }

    /// Composite the UI over each confirmed frame and record the outcome.
    fn present_generation_source(
        &mut self,
        frame: &SceneRenderFrame,
        world: Option<&World>,
        request: FrameGenerationSettings,
        sizes: ([u32; 2], [u32; 2]),
        failure: Option<&str>,
        presentable: &[usize],
    ) -> Result<(bool, RenderStats)> {
        let output = sizes.0;
        #[allow(clippy::expect_used)] // Invariant: the caller ensured the generator.
        let fg = self.framegen.stage.as_ref().expect("generator");
        let sources: Vec<_> = presentable
            .iter()
            .map(|&i| fg.generated[i].view.clone())
            .collect();
        let destinations: Vec<OutputTarget> = sources
            .iter()
            .cloned()
            .map(|view| OutputTarget {
                view,
                format: fg.view_format,
                size: output,
                viewport: Viewport::full(output),
            })
            .collect();
        let outputs: Vec<PresentationOutput<'_>> = sources
            .iter()
            .zip(&destinations)
            .map(|(source, target)| PresentationOutput {
                source: PresentationInput {
                    view: source,
                    size: output,
                },
                target,
            })
            .collect();
        self.complete_generated_source(frame, &outputs, world, request, sizes, failure)
    }
}

/// The NGX constants of this real frame, at the first of `count` generated
/// frames.
fn generation_frame(
    camera: &CameraInstance3D,
    view: &GenerationView,
    jitter: [f32; 2],
    count: u32,
) -> engine_dlss::GenerationFrame {
    engine_dlss::GenerationFrame {
        camera: framegen::generation_camera(
            camera,
            view.aspect,
            view.projection,
            view.current_vp,
            view.previous_vp,
        ),
        jitter,
        motion_scale: [1.0, 1.0],
        reset: view.reset,
        depth_inverted: false,
        camera_motion_included: true,
        hdr: false,
        not_rendering_game_frames: false,
        orthographic: matches!(camera.camera.projection, Projection3D::Orthographic { .. }),
        interpolation: engine_dlss::Interpolation { index: 1, count },
    }
}

/// Keep the FP16 signal linear but normalized across the NGX boundary.
/// Before submission the backbuffer is scratch. Once real composition has
/// been queued, the HUD-less target can be reused for each generated slot.
fn scale_hdr(
    gpu: &GpuContext,
    stage: &mut DlssStage,
    fg: &framegen::stage::FgStage,
    slot: Option<usize>,
    range: f32,
) {
    let (scene, target, gain) = match slot {
        None => (&fg.hudless, &fg.backbuffer, range.recip()),
        Some(i) => (&fg.generated[i], &fg.hudless, range),
    };
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    stage.encode_composite(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        &CompositeDraw {
            scene: &scene.view,
            target: &target.view,
            format: fg.view_format,
            viewport: [0, 0, fg.output[0], fg.output[1]],
            gain,
        },
    );
    if slot.is_some() {
        encoder.copy_texture_to_texture(
            target.texture.as_image_copy(),
            scene.texture.as_image_copy(),
            scene.texture.size(),
        );
    }
    gpu.queue.submit([encoder.finish()]);
}

/// Stage the same real frame once for all interpolation indices.
fn submit_pair(
    fg: &mut framegen::stage::FgStage,
    frame: engine_dlss::GenerationFrame,
) -> Result<(), String> {
    let inputs = engine_dlss::GenerationInputs {
        backbuffer: if frame.hdr {
            &fg.backbuffer.texture
        } else {
            &fg.hudless.texture
        },
        hudless: None,
        ui_alpha: None,
        output_real: None,
        depth: &fg.depth.0,
        motion: &fg.motion.0,
    };
    let outputs: Vec<_> = fg
        .generated
        .iter()
        .take(frame.interpolation.count as usize)
        .map(|color| &color.texture)
        .collect();
    fg.generator
        .submit_pair(&inputs, &frame, &outputs)
        .map_err(|error| format!("DLSS Frame Generation evaluation failed: {error}"))?;
    fg.pending = true;
    Ok(())
}

fn finish_pair(
    fg: &mut framegen::stage::FgStage,
    deadline: Option<std::time::Instant>,
) -> Result<Vec<usize>, String> {
    let result = if let Some(end) = deadline {
        loop {
            match fg.generator.poll_pair() {
                Ok(None) => {
                    let left = end.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        return Ok(Vec::new());
                    }
                    std::thread::sleep(left.min(std::time::Duration::from_micros(200)));
                }
                Ok(Some(flags)) => break Ok(flags),
                Err(error) => break Err(error),
            }
        }
    } else {
        fg.generator.wait_pair()
    };
    fg.pending = false;
    let flags = result.map_err(|error| {
        fg.poisoned = true;
        format!("DLSS Frame Generation completion failed: {error}")
    })?;
    Ok(flags
        .into_iter()
        .enumerate()
        .filter_map(|(slot, flag)| (flag == engine_dlss::Generated::Presentable).then_some(slot))
        .collect())
}
