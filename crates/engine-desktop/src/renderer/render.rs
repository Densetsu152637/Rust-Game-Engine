//! The frame, 2D, 3D and XR eye render paths of [`GpuRenderer`].

use super::host::{DesktopHost, SpriteMode, UpscaleOwner, copy_streams, stream_copies, submit_to};
use super::status::{lighting_status_of, status_of};
use super::{
    EyeTarget, GpuRenderer, RenderStats, atmosphere, clouds, decals, fog, post_effects, scene3d,
    sprite, ssr,
};
use crate::error::{Context, Error, Result, ensure};
use engine_core::bevy_ecs::world::World;
use engine_project::rendering3d::{
    RenderPipelineState, RenderPipelineStatus, SceneRenderFrame, UpscalerMode, UpscalerSettings,
};
use engine_project::runtime::RenderFrame;
use engine_render::RenderTarget;
use engine_render_pipeline::{
    FeatureOverrides, OutputTarget, SceneFrame, ViewData, ViewId, ViewKind, ViewReport, Viewport,
};
use engine_render_post_effects::TEMPORAL_RESOLVE_FEATURE;

impl GpuRenderer {
    /// Encode and submit one frame. At most `max_frames_in_flight` submissions
    /// are retained; backpressure waits on the oldest submission. Invalid CPU
    /// data fails before changing cached resources or submitting partial draws.
    ///
    /// # Errors
    ///
    /// Returns an error if the frame data is invalid or the GPU fails.
    ///
    /// # Panics
    ///
    /// Only if an internal invariant is broken; see [`Self::render_scene`].
    pub fn render(
        &mut self,
        frame: &RenderFrame,
        target: &wgpu::TextureView,
        world: Option<&World>,
    ) -> Result<RenderStats> {
        self.render_scene(&frame.clone().into(), target, world)
    }

    /// Render one frame into `target`. With frame generation active the real
    /// frame is drawn and the generated frames stay available through
    /// [`Self::capture_generated`]; windowed hosts present them in order with
    /// [`Self::render_generated`] instead.
    ///
    /// # Errors
    ///
    /// Returns an error if the frame data is invalid or rendering on the GPU fails.
    ///
    /// # Panics
    ///
    /// Only if an internal invariant is broken; see [`Self::render_generated_with_world`]
    /// and [`Self::render_scene_without_generation`].
    pub fn render_scene(
        &mut self,
        frame: &SceneRenderFrame,
        target: &wgpu::TextureView,
        world: Option<&World>,
    ) -> Result<RenderStats> {
        if let Some(stats) = self.render_generated_with_world(frame, world)? {
            self.present_real(target)?;
            return Ok(stats);
        }
        self.render_scene_without_generation(frame, target, world)
    }

    /// [`Self::render_scene`] for a frame [`Self::render_generated`] declined:
    /// Super Resolution or native rendering.
    ///
    /// # Errors
    ///
    /// Returns an error if the frame data is invalid or rendering on the GPU fails.
    ///
    /// # Panics
    ///
    /// Only if the HDR output disappears while a frame renders.
    pub fn render_scene_without_generation(
        &mut self,
        frame: &SceneRenderFrame,
        target: &wgpu::TextureView,
        world: Option<&World>,
    ) -> Result<RenderStats> {
        if self.hdr.is_none() {
            return self.render_frame(frame, target, world);
        }
        let (width, height) = (self.info.width, self.info.height);
        #[allow(clippy::expect_used)] // Invariant: `hdr` was checked above.
        let linear =
            self.hdr
                .as_mut()
                .expect("checked above")
                .linear_view(&self.gpu.device, width, height);
        self.hdr_frame = true;
        let stats = self.render_frame(frame, &linear, world);
        self.hdr_frame = false;
        let stats = stats?;
        #[allow(clippy::expect_used)] // Invariant: `hdr` was checked above.
        let hdr = self.hdr.as_mut().expect("checked above");
        hdr.present(&self.gpu.device, &self.gpu.queue, target)?;
        self.gpu.check_errors().map_err(Error::external)?;
        Ok(stats)
    }

    /// One frame into `target`, which is the presented target on the SDR path
    /// and the display-linear image on the HDR path.
    fn render_frame(
        &mut self,
        frame: &SceneRenderFrame,
        target: &wgpu::TextureView,
        world: Option<&World>,
    ) -> Result<RenderStats> {
        self.gpu.check_errors().map_err(Error::external)?;
        let request = frame.camera3d.as_ref().map(|c| c.camera.upscaler);
        let stats = match request {
            None => {
                let stats = self.render_2d(frame, target, world)?;
                self.upscaler.native(UpscalerSettings::default());
                stats
            }
            Some(request) if request.mode.requests_dlss() => {
                match self.render_upscaled(frame, target, world, request)? {
                    Some(stats) => stats,
                    None if request.mode.allows_native_temporal() => {
                        // DLSS could not run: the status holds why. The native
                        // resolve then owns the jitter and the Upscale stage.
                        let reason = self.upscaler.status().fallback_reason.clone();
                        self.render_temporal(frame, target, world, request, reason)?
                    }
                    None => self.render_native(frame, target, world)?,
                }
            }
            Some(request) if request.mode == UpscalerMode::NativeTemporal => {
                self.render_temporal(frame, target, world, request, None)?
            }
            Some(request) => {
                let stats = self.render_native(frame, target, world)?;
                self.upscaler.native(request);
                stats
            }
        };
        self.gpu.check_errors().map_err(Error::external)?;
        Ok(stats)
    }

    pub(super) fn output_target(
        &self,
        target: &wgpu::TextureView,
        viewport: crate::PixelRect,
    ) -> OutputTarget {
        OutputTarget {
            view: target.clone(),
            format: self.info.format,
            size: [self.info.width, self.info.height],
            viewport: Viewport {
                x: viewport.x,
                y: viewport.y,
                width: viewport.width,
                height: viewport.height,
            },
        }
    }

    /// Sprites only (no 3D camera), plus registered overlay features.
    fn render_2d(
        &mut self,
        frame: &SceneRenderFrame,
        target: &wgpu::TextureView,
        world: Option<&World>,
    ) -> Result<RenderStats> {
        self.post_effects.set_dof(ViewId::MAIN, None)?;
        self.post_effects.set_motion_blur(ViewId::MAIN, None)?;
        self.post_effects.set_spatial_aa(ViewId::MAIN, None)?;
        self.temporal.set(ViewId::MAIN, None)?;
        self.atmosphere.set(ViewId::MAIN, None)?;
        self.fog.set(ViewId::MAIN, None)?;
        self.clouds.set(ViewId::MAIN, None)?;
        let size = (self.info.width, self.info.height);
        self.sprites.validate_scene(frame, size)?;
        let built = self.sprites.build_overlay(frame, size)?;
        if let Some(scene) = &mut self.scene {
            scene.set_indirect(ViewId::MAIN, None)?;
        }
        self.indirect.forget_view(ViewId::MAIN);
        if !self.has_overlay_features() {
            copy_streams(
                &self.sprites,
                &self.gpu,
                &stream_copies(frame, &self.uploads.streams),
            );
            let desc = built.desc(RenderTarget::Surface);
            submit_to(&mut self.sprites, target, self.info, desc, built.commands)?;
            self.status = RenderPipelineStatus::default();
            return Ok(built.stats);
        }
        let output = OutputTarget {
            view: target.clone(),
            format: self.info.format,
            size: [size.0, size.1],
            viewport: Viewport::full([size.0, size.1]),
        };
        let copies = stream_copies(frame, &self.uploads.streams);
        let mut host = DesktopHost {
            sprites: &mut self.sprites,
            mode: SpriteMode::Alone(built.into()),
            stats: RenderStats::default(),
            stream_copies: copies,
            upscale: None,
        };
        let scene = self
            .scene
            .as_mut()
            .context("overlay features require the render pipeline")?;
        let overrides = FeatureOverrides::default();
        let report = if self.hdr_frame {
            scene.render_overlay_only_linear(&output, world, &overrides, &mut host)?
        } else {
            scene.render_overlay_only(&output, world, &overrides, &mut host)?
        };
        let stats = host.stats;
        self.status = status_of(&report, RenderPipelineState::Rendered, &Default::default());
        Ok(stats)
    }

    /// The 3D scene at output resolution, then sprites/UI.
    fn render_native(
        &mut self,
        frame: &SceneRenderFrame,
        target: &wgpu::TextureView,
        world: Option<&World>,
    ) -> Result<RenderStats> {
        let camera = frame
            .camera3d
            .as_ref()
            .context("a 3D frame needs a Camera3D")?;
        let viewport = self
            .sprites
            .scene_viewport(frame, (self.info.width, self.info.height))?;
        let size = [viewport.width, viewport.height];
        let mut view = scene3d::camera_view(camera, ViewId::MAIN, size, size)?;
        // A requested camera cut discards the view's temporal history
        // (motion, RT denoisers).
        view.reset_history = std::mem::take(&mut self.native_reset);
        let output = self.output_target(target, viewport);
        let (_, stats) = self.draw_3d(frame, view, &output, world, true, UpscaleOwner::Unowned)?;
        Ok(stats)
    }

    /// Validate, upload and render one 3D view into `output`; the sprites
    /// overlay too when `sprites`. `owner` says who owns this view's Upscale
    /// stage; with the native temporal resolve the caller supplies the jitter.
    /// Every other draw clears the view's temporal controls, which releases
    /// its history.
    pub(super) fn draw_3d<'h>(
        &mut self,
        frame: &SceneRenderFrame,
        view: ViewData,
        output: &OutputTarget,
        world: Option<&World>,
        sprites: bool,
        owner: UpscaleOwner<'h>,
    ) -> Result<(ViewReport, RenderStats)> {
        let (upscale, temporal) = match owner {
            UpscaleOwner::Unowned => (None, None),
            UpscaleOwner::Hook(hook) => (Some(hook), None),
            UpscaleOwner::Temporal(settings) => (None, Some(settings)),
        };
        let size = (output.size[0], output.size[1]);
        // Every check runs before any upload or submission.
        self.sprites.validate_scene(frame, size)?;
        let mut lights = scene3d::light_list(frame)?;
        let mode = if sprites {
            SpriteMode::Over(self.sprites.build_overlay(frame, size)?.into())
        } else {
            SpriteMode::Skip
        };
        self.pipeline()?;
        let mut view = view;
        // Every 3D path of an HDR frame (native, temporal, DLSS) writes
        // display-linear colour for the HDR output pass; XR eyes and frame
        // generation inputs are drawn outside `hdr_frame`.
        view.linear_output = self.hdr_frame;
        let post_status = self.post_host.prepare(frame, &mut view)?;
        post_effects::prepare(
            &self.post_effects,
            frame,
            &mut view,
            upscale.is_some() || temporal.is_some(),
        )?;
        ssr::prepare(frame, &mut view)?;
        // Before anything reads the lights: reddens the sun on surfaces.
        atmosphere::prepare(&self.atmosphere, frame, &view, &mut lights)?;
        fog::enable_volumes(frame, &mut view);
        fog::prepare(&self.fog, frame, &view, world)?;
        clouds::prepare(&self.clouds, frame, &view, world)?;
        decals::prepare(frame, &mut view)?;
        // The upscaler mode alone drives the resolve: an authored
        // `render_features` entry for it is ignored.
        view.features
            .set(TEMPORAL_RESOLVE_FEATURE, temporal.is_some());
        self.temporal.set(view.id, temporal)?;
        #[allow(clippy::expect_used)] // Invariant: the caller created the pipeline.
        let pipeline = self.scene.as_mut().expect("created above");
        self.rt
            .prepare(&self.gpu, pipeline, frame, &lights, &mut view)?;
        let Self {
            gpu,
            sprites: sprite_renderer,
            scene,
            uploads,
            indirect,
            status,
            lighting,
            post,
            rt,
            ..
        } = self;
        #[allow(clippy::expect_used)] // Invariant: the caller created the pipeline.
        let scene = scene.as_mut().expect("created above");
        let inputs = uploads.sync(gpu, frame, &view)?;
        let candidate = indirect.resolve(gpu, view.id, frame)?;
        scene.set_indirect(view.id, candidate.clone())?;
        indirect.commit(view.id, frame, candidate);
        let copies = stream_copies(frame, &uploads.streams);
        let mut host = DesktopHost {
            sprites: sprite_renderer,
            mode,
            stats: RenderStats::default(),
            stream_copies: copies,
            upscale,
        };
        let report = scene.render_view_with_visibility(
            &SceneFrame {
                view: &view,
                meshes: &inputs.meshes,
                lights: &lights,
                world,
            },
            output,
            &mut host,
            inputs.visibility.as_deref(),
        )?;
        let mut stats = inputs.stats;
        stats.draws += report.draws;
        stats.batches += report.draw_calls;
        stats.hiz_occluders = report.visibility.occluders;
        stats.hiz_candidates = report.visibility.candidates;
        stats.hiz_indirect = report.visibility.active;
        sprite::add_stats(&mut stats, host.stats);
        let overrides = frame
            .camera3d
            .as_ref()
            .map(|c| c.camera.effective_render_features())
            .unwrap_or_default();
        if view.kind == ViewKind::Camera {
            *status = status_of(&report, RenderPipelineState::Rendered, &overrides);
            *lighting = lighting_status_of(&report.lighting, frame.lights.len());
            *post = post_status;
            rt.finish(&report);
        }
        Ok((report, stats))
    }

    /// Blocking diagnostic of the main view's last compacted opaque camera
    /// draws: the survivor count the GPU wrote into every indirect command
    /// and a depth-disabled replay of those commands. `None` when the last
    /// frame used the direct path. For tests and tooling.
    ///
    /// # Errors
    ///
    /// Returns an error if the pipeline fails to read the diagnostic back.
    pub fn visibility_diagnostic(
        &self,
    ) -> Result<Option<engine_render_pipeline::visibility::VisibilityDiagnostic>> {
        match &self.scene {
            Some(scene) => Ok(scene.visibility_diagnostic(ViewId::MAIN)?),
            None => Ok(None),
        }
    }

    /// Render `frame`'s 3D scene once per eye into externally owned targets
    /// (OpenXR swapchain images, or any texture), each with its own view and
    /// projection and its own history. 2D sprites/UI are not drawn into the
    /// eyes (an XR host composes UI as its own layer); overlay features run.
    /// Lighting and feature overrides come from the frame's 3D camera.
    ///
    /// # Errors
    ///
    /// Returns an error if an eye uses [`ViewId::MAIN`], an eye's matrices or size are
    /// rejected, or rendering on the GPU fails.
    pub fn render_eyes(
        &mut self,
        frame: &SceneRenderFrame,
        eyes: &[EyeTarget<'_>],
        world: Option<&World>,
    ) -> Result<Vec<RenderStats>> {
        self.gpu.check_errors().map_err(Error::external)?;
        let mut stats = Vec::with_capacity(eyes.len());
        for eye in eyes {
            ensure!(
                eye.view != ViewId::MAIN,
                "eye views need their own ids (ViewId::LEFT_EYE, ViewId::RIGHT_EYE)"
            );
            let mut view = ViewData::new(
                eye.view,
                eye.world_from_view,
                eye.clip_from_view,
                eye.size,
                eye.size,
            )?;
            view.kind = ViewKind::XrEye;
            if let Some(camera) = &frame.camera3d {
                view.ambient = glam::Vec3::splat(camera.camera.lighting.ambient);
                view.features = FeatureOverrides(camera.camera.effective_render_features());
            }
            let output = OutputTarget {
                view: eye.target.clone(),
                format: eye.format,
                size: eye.size,
                viewport: Viewport::full(eye.size),
            };
            let (_, eye_stats) =
                self.draw_3d(frame, view, &output, world, false, UpscaleOwner::Unowned)?;
            stats.push(eye_stats);
        }
        self.gpu.check_errors().map_err(Error::external)?;
        Ok(stats)
    }
}
