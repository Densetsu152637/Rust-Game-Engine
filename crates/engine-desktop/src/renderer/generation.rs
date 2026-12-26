//! The DLSS Frame Generation path of [`GpuRenderer`]: the gating entry points,
//! presentation of the generated frames and their read-back.

#[cfg(any(feature = "dlss", test))]
use super::PresentationOutput;
#[cfg(feature = "dlss")]
use super::upscale::dlss_stage::CompositeDraw;
use super::{CapturedFrame, GpuRenderer, RenderStats};
use crate::error::{Context, Error, Result, ensure};
use engine_core::bevy_ecs::world::World;
use engine_project::rendering3d::{FrameGenerationMode, FrameGenerationSettings, SceneRenderFrame};
use engine_render_pipeline::FeatureOverrides;
#[cfg(any(feature = "dlss", test))]
use engine_render_pipeline::ViewId;

impl GpuRenderer {
    /// Render with a bounded flag-readback budget for the window presenter.
    pub(crate) fn render_window_generation(
        &mut self,
        frame: &SceneRenderFrame,
        world: Option<&World>,
        budget: std::time::Duration,
    ) -> Result<Option<RenderStats>> {
        self.framegen.budget = Some(budget);
        self.framegen.submitted = None;
        let result = self.render_generated_with_world(frame, world);
        self.framegen.budget = None;
        result
    }

    pub(crate) fn generation_start(&self) -> std::time::Instant {
        self.framegen
            .submitted
            .unwrap_or_else(std::time::Instant::now)
    }

    pub(crate) fn generation_slot(&self, index: usize) -> usize {
        self.framegen.presentable[index]
    }

    pub(crate) fn generation_limit(&self) -> Option<std::num::NonZeroU32> {
        #[cfg(feature = "dlss")]
        if let crate::dlss::DeviceSupport::Ready(paths) = &self.upscaler.device.0 {
            return paths.frame_generation_fps;
        }
        None
    }

    /// Render the real frame through DLSS Frame Generation when requested and
    /// supported: the scene (optionally super-resolved) into the engine's
    /// HUD-less color, plus 2D/UI into its backbuffer, then NGX generates the
    /// frames between the previous and this real frame. Hosts then present
    /// [`Self::present_generated`] for `0..generated_frame_count()` followed by
    /// [`Self::present_real`]. `Ok(None)`: not requested or unsupported (see
    /// [`Self::frame_generation_status`]); render with [`Self::render_scene`].
    ///
    /// # Errors
    ///
    /// Returns an error if the frame is invalid or rendering or frame generation fails.
    ///
    /// # Panics
    ///
    /// Only if an internal invariant is broken; see [`Self::render_generated_with_world`].
    pub fn render_generated(&mut self, frame: &SceneRenderFrame) -> Result<Option<RenderStats>> {
        self.render_generated_with_world(frame, None)
    }

    /// World-aware Frame Generation entry point; late replayable extensions
    /// retain the same extracted-world access as ordinary presentation.
    ///
    /// # Errors
    ///
    /// Returns an error if the frame is invalid or rendering or frame generation fails.
    ///
    /// # Panics
    ///
    /// Only if the pipeline is missing right after it was created.
    pub fn render_generated_with_world(
        &mut self,
        frame: &SceneRenderFrame,
        world: Option<&World>,
    ) -> Result<Option<RenderStats>> {
        self.gpu.check_errors().map_err(Error::external)?;
        let request = frame
            .camera3d
            .as_ref()
            .map(|c| c.camera.frame_generation)
            .unwrap_or_default();
        if request.mode == FrameGenerationMode::Off {
            self.framegen.off(request);
            return Ok(None);
        }
        let viewport = self
            .sprites
            .scene_viewport(frame, (self.info.width, self.info.height))?;
        self.framegen.discard_frames();
        let output = [viewport.width, viewport.height];
        #[cfg(feature = "dlss")]
        let prior = self
            .framegen
            .stage
            .as_ref()
            .map_or((output, output), |s| (s.output, s.render));
        #[cfg(not(feature = "dlss"))]
        let prior = (output, output);
        // Known capability/blocker failures must fall back before acquiring any
        // presentation snapshots. In particular, a disabled extension's hook
        // cannot prevent native rendering on a device without FG support.
        if let Some(reason) = self.framegen.precheck(
            request,
            &self.upscaler.device,
            self.presentation_blocker(frame).as_deref(),
            prior,
        ) {
            self.framegen.fallback(request, &reason);
            return Ok(None);
        }
        let overrides = FeatureOverrides(
            frame
                .camera3d
                .as_ref()
                .map(|c| c.camera.effective_render_features())
                .unwrap_or_default(),
        );
        self.pipeline()?.begin_presentation_sequence(&overrides)?;
        let result = self.render_generated_frame(frame, request, viewport, world);
        #[allow(clippy::expect_used)] // Invariant: `pipeline` created it above.
        let scene = self.scene.as_mut().expect("created above");
        scene.end_presentation_sequence();
        let stats = result?;
        if stats.is_some() {
            self.framegen.viewport = [viewport.x, viewport.y, viewport.width, viewport.height];
            self.framegen.real_ready = true;
        }
        self.gpu.check_errors().map_err(Error::external)?;
        Ok(stats)
    }

    #[cfg(not(feature = "dlss"))]
    fn render_generated_frame(
        &mut self,
        frame: &SceneRenderFrame,
        request: FrameGenerationSettings,
        viewport: crate::PixelRect,
        _world: Option<&World>,
    ) -> Result<Option<RenderStats>> {
        let output = [viewport.width, viewport.height];
        let reason = self
            .framegen
            .precheck(
                request,
                &self.upscaler.device,
                self.presentation_blocker(frame).as_deref(),
                (output, output),
            )
            .unwrap_or_default();
        self.framegen.fallback(request, &reason);
        Ok(None)
    }

    #[cfg(feature = "dlss")]
    fn render_generated_frame(
        &mut self,
        frame: &SceneRenderFrame,
        request: FrameGenerationSettings,
        viewport: crate::PixelRect,
        world: Option<&World>,
    ) -> Result<Option<RenderStats>> {
        let mut stage = self.take_stage();
        self.hdr_frame = self.hdr.is_some();
        let result = self.generate_with_stage(&mut stage, frame, request, viewport, world);
        self.hdr_frame = false;
        self.upscaler.dlss = Some(stage);
        result
    }

    /// Complete an already rendered source, then present it even if NGX failed.
    /// Kept outside the SDK wrapper so tests can exercise the actual host's
    /// retained-colour/history path without claiming a successful NGX evaluation.
    #[cfg(any(feature = "dlss", test))]
    pub(super) fn complete_generated_source(
        &mut self,
        frame: &SceneRenderFrame,
        outputs: &[PresentationOutput<'_>],
        world: Option<&World>,
        request: FrameGenerationSettings,
        sizes: ([u32; 2], [u32; 2]),
        failure: Option<&str>,
    ) -> Result<(bool, RenderStats)> {
        let camera = frame
            .camera3d
            .as_ref()
            .context("frame generation requires a Camera3D")?;
        let success = self.framegen.complete_evaluation(
            self.scene
                .as_ref()
                .and_then(|scene| scene.committed_scene_id(ViewId::MAIN))
                .context("no committed source for frame generation")?,
            camera,
            std::time::Instant::now(),
            request,
            sizes,
            failure,
        );
        let stats = self.composite_presentations(frame, outputs, world)?;
        Ok((success, stats))
    }

    /// Presentable generated frames of the last [`Self::render_generated`].
    pub fn generated_frame_count(&self) -> usize {
        self.framegen.presentable.len()
    }

    /// Draw generated frame `index` (presentation order) into `target`, a
    /// view of this renderer's target size and format.
    ///
    /// # Errors
    ///
    /// Returns an error if there is no generated frame `index` or drawing it fails.
    pub fn present_generated(&mut self, index: usize, target: &wgpu::TextureView) -> Result<()> {
        let slot = *self
            .framegen
            .presentable
            .get(index)
            .context("no such generated frame")?;
        self.blit_generation(Some(slot), target)
    }

    /// Draw the last real frame of [`Self::render_generated`] into `target`.
    ///
    /// # Errors
    ///
    /// Returns an error if there is no generated-path real frame or drawing it fails.
    pub fn present_real(&mut self, target: &wgpu::TextureView) -> Result<()> {
        ensure!(
            self.framegen.real_ready,
            "no generated-path real frame to present"
        );
        self.blit_generation(None, target)
    }

    /// Record generated frames a host actually presented to a surface.
    pub fn note_generated_presented(&mut self, count: usize) {
        self.framegen.note_presented(count);
    }

    /// Read back the last real frame's generated frames (presentation order)
    /// followed by the real frame, as tightly packed sRGB RGBA8 rows of the 3D
    /// viewport size. For tests and tools without a window.
    ///
    /// # Errors
    ///
    /// Returns an error for HDR frames or if reading a frame back fails.
    pub fn capture_generated(&self) -> Result<Vec<CapturedFrame>> {
        self.capture_generated_frames()
    }

    #[cfg(not(feature = "dlss"))]
    fn blit_generation(&mut self, _: Option<usize>, _: &wgpu::TextureView) -> Result<()> {
        crate::error::bail!("frame generation is not built")
    }

    #[cfg(not(feature = "dlss"))]
    fn capture_generated_frames(&self) -> Result<Vec<CapturedFrame>> {
        Ok(Vec::new())
    }

    #[cfg(feature = "dlss")]
    fn blit_generation(&mut self, slot: Option<usize>, target: &wgpu::TextureView) -> Result<()> {
        let fg = self
            .framegen
            .stage
            .as_ref()
            .context("no frame generation stage")?;
        let source = match slot {
            Some(slot) => &fg.generated[slot].view,
            None => &fg.backbuffer.view,
        };
        let stage = self
            .upscaler
            .dlss
            .as_mut()
            .context("no frame generation stage")?;
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let linear = self
            .hdr
            .as_mut()
            .map(|hdr| hdr.linear_view(&self.gpu.device, self.info.width, self.info.height));
        stage.encode_composite(
            &self.gpu.device,
            &self.gpu.queue,
            &mut encoder,
            &CompositeDraw {
                scene: source,
                target: linear.as_ref().unwrap_or(target),
                format: self.info.format,
                viewport: self.framegen.viewport,
                gain: 1.0,
            },
        );
        self.gpu.queue.submit([encoder.finish()]);
        if let Some(hdr) = self.hdr.as_mut() {
            hdr.present(&self.gpu.device, &self.gpu.queue, target)?;
        }
        self.gpu.check_errors().map_err(Error::external)
    }

    #[cfg(feature = "dlss")]
    fn capture_generated_frames(&self) -> Result<Vec<CapturedFrame>> {
        let Some(fg) = self
            .framegen
            .stage
            .as_ref()
            .filter(|_| self.framegen.real_ready)
        else {
            return Ok(Vec::new());
        };
        ensure!(
            self.hdr.is_none(),
            "RGBA8 capture is SDR only, use HDR presentation and linear readback"
        );
        let [width, height] = fg.output;
        let read = |texture: &wgpu::Texture, generated| -> Result<CapturedFrame> {
            Ok(CapturedFrame {
                generated,
                width,
                height,
                rgba8: engine_render_wgpu::read_texture_rgba(&self.gpu, texture, width, height)
                    .map_err(Error::external)?,
            })
        };
        let mut frames = self
            .framegen
            .presentable
            .iter()
            .map(|&slot| read(&fg.generated[slot].texture, true))
            .collect::<Result<Vec<_>>>()?;
        frames.push(read(&fg.backbuffer.texture, false)?);
        Ok(frames)
    }
}
