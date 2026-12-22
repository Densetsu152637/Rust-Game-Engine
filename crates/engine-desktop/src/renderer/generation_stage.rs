//! One real frame through DLSS Frame Generation (SDK builds): prepare the NGX
//! features, render the UI-free scene, evaluate the generated frames and
//! composite the UI over every presentable image.

use super::super_resolution::SuperResolveOptions;
use super::upscale::dlss_stage::DlssStage;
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

        view.reset = self
            .pipeline()?
            .committed_scene_reset(ViewId::MAIN)
            .unwrap_or(view.reset);
        if view.reset {
            view.previous_vp = view.current_vp;
        }

        // NGX sees only the UI-free scene. Every presentable output receives
        // the same late painter/filter pass after all evaluations finish.
        // Generated frames between the previous and this real frame.
        let count = request.multiplier - 1;
        let jitter = framegen::generation_jitter(jitter, render);
        let generation = generation_frame(camera, &view, jitter, count);
        #[allow(clippy::expect_used)] // Invariant: the caller ensured the generator.
        let fg = self.framegen.stage.as_mut().expect("generator");
        let (presentable, failure) = evaluate_generation(fg, generation);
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
        match framegen::stage::FgStage::new(context, session_options, output, render) {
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
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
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

    /// Composite the UI over the real frame (into the backbuffer) and every
    /// presentable generated frame, recording the evaluation's outcome.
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
        let sources: Vec<wgpu::TextureView> = std::iter::once(fg.hudless.view.clone())
            .chain(presentable.iter().map(|&i| fg.generated[i].view.clone()))
            .collect();
        let destinations: Vec<OutputTarget> = std::iter::once(fg.backbuffer.view.clone())
            .chain(presentable.iter().map(|&i| fg.generated[i].view.clone()))
            .map(|view| OutputTarget {
                view,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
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
        orthographic: matches!(camera.camera.projection, Projection3D::Orthographic { .. }),
        interpolation: engine_dlss::Interpolation { index: 1, count },
    }
}

/// Evaluate every generated frame of `template.interpolation.count`, resetting
/// NGX history at most on the first. Returns the presentable slots and the
/// failure, if any; a failure poisons the generator and drops every slot.
#[allow(unreachable_code, unused_variables)] // uninhabited without the SDK
fn evaluate_generation(
    fg: &mut framegen::stage::FgStage,
    template: engine_dlss::GenerationFrame,
) -> (Vec<usize>, Option<String>) {
    let count = template.interpolation.count;
    let mut presentable = Vec::new();
    let mut failure = None;
    for index in 1..=count {
        let inputs = engine_dlss::GenerationInputs {
            backbuffer: &fg.hudless.texture,
            hudless: None,
            depth: &fg.depth.0,
            motion: &fg.motion.0,
        };
        let generation = engine_dlss::GenerationFrame {
            reset: template.reset && index == 1,
            interpolation: engine_dlss::Interpolation { index, count },
            ..template
        };
        match fg.generator.evaluate(
            &inputs,
            &generation,
            &fg.generated[index as usize - 1].texture,
        ) {
            Ok(engine_dlss::Generated::Presentable) => presentable.push(index as usize - 1),
            Ok(_) => {}
            Err(error) => {
                failure = Some(format!("DLSS Frame Generation evaluation failed: {error}"));
                break;
            }
        }
    }
    if failure.is_some() {
        fg.poisoned = true;
        presentable.clear();
    }
    (presentable, failure)
}
