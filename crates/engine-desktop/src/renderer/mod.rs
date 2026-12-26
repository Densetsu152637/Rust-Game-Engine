//! Native rendering for games, editor viewports and offscreen tests.
//!
//! * [`GpuRenderer`] (this file): 3D scenes through `engine-render-pipeline`
//!   (HDR stages, render features, DLSS host hooks) and 2D sprites/UI
//!   through a [`SpriteRenderer`] sharing the caller's [`GpuContext`]. The
//!   sprites run as the pipeline's `engine.sprites` overlay node.
//! * [`SpriteRenderer`] (`sprite.rs`): backend-neutral conversion of a
//!   [`RenderFrame`](engine_project::runtime::RenderFrame) into
//!   `engine-render` draw commands.
//! * `scene3d.rs`: engine scene data to pipeline inputs and CPU validation.
//! * `render.rs`: the frame, 2D, 3D and XR eye render paths of
//!   [`GpuRenderer`].
//! * `host.rs`: the pipeline's host hooks (sprite overlay, stream copies).
//! * `status.rs`: lighting and pipeline status reports.
//! * `temporal_path.rs`, `super_resolution.rs`: the upscaled render paths of
//!   [`GpuRenderer`].
//! * `generation.rs`, `generation_stage.rs`: its Frame Generation path.
//! * `material2d.rs`: material shaders on sprites.
//! * `cache.rs`: Arc-keyed mesh/texture handle caches with eviction.
//! * `vertex.rs`: the 48-byte vertex record and its neutral layout.

mod atmosphere;
mod cache;
mod clouds;
mod decals;
mod fog;
mod framegen;
mod generation;
#[cfg(feature = "dlss")]
mod generation_stage;
mod hdr;
mod host;
mod material2d;
mod particles;
mod post;
mod post_effects;
#[cfg(feature = "dlss")]
mod reconstruction;
mod render;
mod rt;
mod scene3d;
mod sprite;
mod ssr;
mod status;
mod super_resolution;
mod temporal;
mod temporal_path;
mod upscale;
mod vertex;

pub use framegen::{MAX_GENERATION_GAP, MAX_PRESENT_SPACING, PresentPacer, presentation_offsets};
pub use rt::{effects_settings, prepare_ray_tracing, request_ray_tracing, rt_names};
pub use scene3d::ActiveIndirectBudgetExceeded;
pub use scene3d::{LIT_WGSL, TextureResidencyStats, camera_matrix};
pub use sprite::{SpriteRenderer, TEXTURED_WGSL};
pub use status::preview_pipeline_status;
pub use temporal::{halton, jitter_matrix, jitter_offset, jitter_phase_count, pixel_motion};

use crate::error::{Context, Error, Result, ensure};
use crate::{GpuContext, HdrStatus, RenderTargetInfo, UpscalerDevice};
use engine_core::bevy_ecs::world::World;
use engine_project::lights::LightingStatus;
use engine_project::particles::ParticleFrame;
use engine_project::post::PostStatus;
use engine_project::rendering3d::{
    FrameGenerationStatus, RenderPipelineState, RenderPipelineStatus, SceneRenderFrame,
    UpscalerStatus,
};
use engine_render_pipeline::atmosphere::AtmosphereControls;
use engine_render_pipeline::clouds::CloudControls;
use engine_render_pipeline::fog::FogControls;
use engine_render_pipeline::{
    FeatureOverrides, GpuTexture, HdrOutputSettings, OutputTarget, ParticleReport,
    ParticleTickReport, PipelineFeatures, PresentationInput, ScenePipeline, Stage, ViewId, names,
};
use engine_render_post_effects::{
    DepthOfFieldFeature, MotionBlurFeature, PostEffects, SpatialAaFeature, TemporalControls,
    TemporalResolveFeature,
};
use engine_render_wgpu::{WgpuBackend, WgpuOptions};
use glam::Mat4;
use host::{DesktopHost, SpriteMode, UpscaleOwner, stream_copies};
#[cfg(any(feature = "dlss", test))]
use status::auto_temporal_framegen_reason;
use status::status_of;
use std::sync::Arc;

/// Upper bounds a renderer enforces on one frame.
#[derive(Clone, Copy, Debug)]
pub struct RenderLimits {
    /// Draws per frame.
    pub max_draws: usize,
    /// Mesh data bytes.
    pub max_mesh_bytes: usize,
    /// Texture data bytes.
    pub max_texture_bytes: usize,
    /// Submissions retained before the host waits for the GPU.
    pub max_frames_in_flight: usize,
}
impl Default for RenderLimits {
    fn default() -> Self {
        Self {
            max_draws: 65_536,
            max_mesh_bytes: 256 * 1024 * 1024,
            max_texture_bytes: 512 * 1024 * 1024,
            max_frames_in_flight: 2,
        }
    }
}

/// Counters of a rendered frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    /// Draws recorded.
    pub draws: usize,
    /// Consecutive compatible pipeline/texture/camera groups of sprites plus
    /// instanced 3D draw calls; painter order is never changed merely to
    /// reduce binding changes.
    pub batches: usize,
    /// Meshes uploaded this frame.
    pub mesh_uploads: usize,
    /// Textures uploaded this frame.
    pub texture_uploads: usize,
    /// Meshes held in the cache.
    pub cached_meshes: usize,
    /// Textures held in the cache.
    pub cached_textures: usize,
    /// Certified Hi-Z occluders drawn for the last 3D view (zero when the
    /// camera did not request `engine.hiz.visibility`).
    pub hiz_occluders: usize,
    /// Opaque instances the last 3D view queried against the Hi-Z pyramid.
    pub hiz_candidates: usize,
    /// The last 3D view drew its opaque geometry from GPU-compacted indirect
    /// commands; false is the unchanged direct path.
    pub hiz_indirect: bool,
}

/// One XR eye (or any externally owned view target): a caller-supplied
/// camera transform and projection rendered into `target`.
pub struct EyeTarget<'a> {
    /// Stable id of this eye's history (`ViewId::LEFT_EYE`/`RIGHT_EYE`).
    pub view: ViewId,
    /// Camera-to-world transform of the eye.
    pub world_from_view: Mat4,
    /// View-to-clip projection (WebGPU depth 0..1), for example an OpenXR
    /// asymmetric field of view.
    pub clip_from_view: Mat4,
    /// The view rendered into.
    pub target: &'a wgpu::TextureView,
    /// Format of `target`.
    pub format: wgpu::TextureFormat,
    /// Size of `target` in pixels.
    pub size: [u32; 2],
}

/// One UI-free presentation image and its final output target. Source and
/// target may be the same image; late composition snapshots the source first.
pub struct PresentationOutput<'a> {
    /// The UI-free image.
    pub source: PresentationInput<'a>,
    /// Where the composed image is written.
    pub target: &'a OutputTarget,
}

/// A renderer usable by a game window, editor viewport or offscreen test. CPU
/// assets are immutable Arc snapshots: retaining the same Arc means unchanged;
/// publish a new Arc for edits. GPU resources retain the Arc to prevent address
/// reuse and are evicted after their last frame reference.
///
/// A frame with a 3D camera renders through the [`ScenePipeline`]: HDR
/// scene colour, registered render features ([`Self::set_features`]), the
/// output operator into the target, then 2D sprites/UI (the
/// `engine.sprites` overlay node) and overlay features. Frames without a 3D
/// camera draw sprites directly (plus overlay features when registered).
///
/// A 3D camera whose `upscaler` requests DLSS Super Resolution renders through
/// the temporal stage (see [`Self::upscaler_status`]) when the device was
/// prepared by [`crate::request_upscaler_gpu`]; otherwise the frame renders
/// natively and the status reports why.
pub struct GpuRenderer {
    /// The GPU context the renderer draws with.
    pub gpu: GpuContext,
    info: RenderTargetInfo,
    sprites: SpriteRenderer<WgpuBackend>,
    scene: Option<ScenePipeline>,
    uploads: scene3d::SceneUploads,
    indirect: scene3d::AuthoredIndirectCache,
    #[cfg_attr(not(feature = "dlss"), allow(dead_code))]
    depth_export: Option<Arc<engine_render_pipeline::DepthExport>>,
    status: RenderPipelineStatus,
    lighting: LightingStatus,
    post: PostStatus,
    post_host: post::PostHost,
    post_effects: PostEffects,
    /// Per-view settings and history of the native temporal resolve.
    temporal: TemporalControls,
    atmosphere: AtmosphereControls,
    fog: FogControls,
    clouds: CloudControls,
    rt: rt::RtHost,
    /// A camera cut requested for the next native view (`reset_history`).
    native_reset: bool,
    skipped_particle_emitters: Vec<String>,
    particle_textures: particles::ParticleTextures,
    upscaler: upscale::Upscaler,
    framegen: framegen::FrameGeneration,
    /// HDR display output while enabled ([`Self::enable_hdr_output`]).
    hdr: Option<hdr::HdrOutput>,
    /// A frame is rendering into the HDR display-linear image.
    hdr_frame: bool,
    hdr_status: HdrStatus,
}

/// HDR generation needs writable FP16 storage in addition to render targets.
const HDR_FRAME_GENERATION_REASON: &str =
    "HDR frame generation requires Rgba16Float storage textures";

impl GpuRenderer {
    /// # Errors
    ///
    /// Returns an error if the target is zero-sized or exceeds the device limit, `limits`
    /// are invalid, or creating the GPU resources fails.
    pub fn new(gpu: GpuContext, info: RenderTargetInfo, limits: RenderLimits) -> Result<Self> {
        ensure!(
            info.width > 0 && info.height > 0,
            "render target must be nonzero"
        );
        sprite::validate_limits(&limits)?;
        let max = gpu.device.limits().max_texture_dimension_2d;
        ensure!(
            info.width <= max && info.height <= max,
            "render target exceeds device limit"
        );
        let backend = WgpuBackend::from_context_with(
            gpu.clone(),
            WgpuOptions {
                frames_in_flight: limits.max_frames_in_flight as u32,
                ..Default::default()
            },
        );
        let mut sprites = SpriteRenderer::new(backend, limits)?;
        sprites.set_lighting_limits(gpu.device.limits().clone());
        sprites.set_surface_size((info.width, info.height));
        gpu.check_errors().map_err(Error::external)?;
        let atmosphere = AtmosphereControls::default();
        Ok(Self {
            gpu,
            info,
            sprites,
            scene: None,
            uploads: Default::default(),
            indirect: Default::default(),
            depth_export: None,
            status: RenderPipelineStatus::default(),
            lighting: LightingStatus::default(),
            post: PostStatus::default(),
            post_host: post::PostHost::default(),
            post_effects: PostEffects::default(),
            temporal: TemporalControls::default(),
            clouds: CloudControls::with_atmosphere(atmosphere.clone()),
            atmosphere,
            fog: FogControls::default(),
            rt: rt::RtHost::default(),
            native_reset: false,
            skipped_particle_emitters: Vec::new(),
            particle_textures: Default::default(),
            upscaler: upscale::Upscaler::new(UpscalerDevice::default()),
            framegen: framegen::FrameGeneration::new(),
            hdr: None,
            hdr_frame: false,
            hdr_status: HdrStatus::default(),
        })
    }

    /// [`Self::new`] on a device from [`crate::request_upscaler_gpu`], which
    /// records whether DLSS can run on it.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::new`].
    pub fn with_upscaler_device(
        gpu: GpuContext,
        info: RenderTargetInfo,
        limits: RenderLimits,
        device: UpscalerDevice,
    ) -> Result<Self> {
        let mut renderer = Self::new(gpu, info, limits)?;
        renderer.framegen.clear();
        renderer.upscaler.set_device(device);
        Ok(renderer)
    }

    /// What the upscaler did for the last rendered 3D frame.
    pub fn upscaler_status(&self) -> &UpscalerStatus {
        self.upscaler.status()
    }

    /// What frame generation did for the last rendered 3D frame.
    pub fn frame_generation_status(&self) -> &FrameGenerationStatus {
        self.framegen.status()
    }

    /// Registered render features and their state in the last camera view
    /// (or overlay-only frame).
    pub fn pipeline_status(&self) -> &RenderPipelineStatus {
        &self.status
    }

    /// Light culling, clustering and shadow allocation of the last camera
    /// view.
    pub fn lighting_status(&self) -> &LightingStatus {
        &self.lighting
    }

    /// The effective post-processing of the last camera view: influencing
    /// volumes, the settings summary and any LUT error.
    pub fn post_status(&self) -> &PostStatus {
        &self.post
    }

    /// Ray-traced lighting of the last camera view: the tier and, per
    /// effect, `ray_traced` / `fallback` / `disabled` with the reason; `None`
    /// while no frame enabled an `engine.rt.*` feature.
    pub fn ray_tracing_status(&self) -> Option<&engine_project::raytracing::RayTracingReport> {
        self.rt.report()
    }

    /// [`Self::ray_tracing_status`] in `engine-render-rt`'s types.
    pub fn rt_effects_status(&self) -> Option<engine_render_rt::RtEffectsStatus> {
        self.rt.effects_status()
    }

    /// Record the outcome of [`crate::prepare_ray_tracing`] for this
    /// renderer's device: an `Err` (the adapter cannot run the hardware tier)
    /// becomes the fallback reason of every ray-traced effect.
    pub fn note_ray_tracing_request(
        &mut self,
        request: Option<std::result::Result<(), engine_render_rt::RayTracingStatus>>,
    ) {
        if let Some(Err(status)) = request {
            self.rt.set_unavailable(status);
        }
    }

    /// Select 3D framing for this host. A change invalidates temporal history.
    /// Use the same [`crate::SceneFraming::fit`] for picking.
    pub fn set_scene_framing(&mut self, framing: crate::SceneFraming) {
        if self.sprites.scene_framing != framing {
            self.sprites.scene_framing = framing;
            self.reset_temporal_history();
        }
    }

    /// Discard upscaler and frame generation history before the next frame
    /// (camera cut, teleport, scene transition, resume after a pause). Resizes
    /// and quality changes reset automatically.
    pub fn reset_temporal_history(&mut self) {
        self.native_reset = true;
        self.upscaler.request_reset();
        self.framegen.request_reset();
    }

    /// The presented target: with HDR output enabled the surface's HDR
    /// format, not the internal display-linear render format.
    pub fn target_info(&self) -> RenderTargetInfo {
        match &self.hdr {
            Some(hdr) => RenderTargetInfo {
                format: hdr.present_format,
                ..self.info
            },
            None => self.info,
        }
    }

    /// Set the presented surface format of an SDR renderer (the surface was
    /// reconfigured). Not valid while HDR output is enabled.
    pub(crate) fn set_target_format(&mut self, format: wgpu::TextureFormat) {
        debug_assert!(self.hdr.is_none(), "disable HDR output first");
        self.info.format = format;
    }

    /// Requested versus active HDR output (see [`HdrStatus`]).
    pub fn hdr_status(&self) -> &HdrStatus {
        &self.hdr_status
    }

    /// Record an HDR request that cannot run (surface fallback) so the status
    /// reports why; the renderer stays on the SDR path.
    pub fn note_hdr_fallback(&mut self, status: HdrStatus) {
        self.disable_hdr_output();
        self.hdr_status = status;
    }

    /// Switch to HDR display output. The renderer was created for the HDR
    /// surface format of `settings.encoding` (`Rgba16Float` for scRGB,
    /// `Rgb10a2Unorm` for PQ). From now on scene, post, sprites and UI render
    /// into an `Rgba16Float` display-linear image (`1.0` = paper white, so the
    /// UI sits at paper white) and one pass encodes it into the `target` of
    /// each presentation. Frame generation uses the same linear format.
    ///
    /// # Errors
    ///
    /// Returns an error if the HDR output cannot be created or the GPU reports a failure.
    pub fn enable_hdr_output(
        &mut self,
        settings: HdrOutputSettings,
        status: HdrStatus,
    ) -> Result<()> {
        self.disable_hdr_output();
        let output = hdr::HdrOutput::new(&self.gpu.device, settings, self.info.format, status)?;
        self.hdr_status = output.status.clone();
        self.hdr = Some(output);
        self.info.format = hdr::LINEAR_FORMAT;
        self.framegen.clear();
        let formats = self
            .gpu
            .adapter
            .get_texture_format_features(hdr::LINEAR_FORMAT);
        let writable = formats
            .allowed_usages
            .contains(wgpu::TextureUsages::STORAGE_BINDING);
        self.framegen
            .set_output_gate((!writable).then(|| HDR_FRAME_GENERATION_REASON.to_owned()));
        self.gpu.check_errors().map_err(Error::external)
    }

    /// Return to the SDR path (the surface format is the render format again).
    pub fn disable_hdr_output(&mut self) {
        if let Some(output) = self.hdr.take() {
            self.info.format = output.present_format;
            self.framegen.clear();
            self.framegen.set_output_gate(None);
            self.hdr_status = HdrStatus::default();
        }
    }

    /// The display-linear image of the last HDR frame (tests and tools).
    pub fn hdr_linear_texture(&self) -> Option<&wgpu::Texture> {
        self.hdr.as_ref().and_then(|hdr| hdr.linear_texture())
    }

    /// The 3D render pipeline, created on first use.
    ///
    /// # Errors
    ///
    /// Returns an error if creating the pipeline or registering its features fails.
    ///
    /// # Panics
    ///
    /// Only if the pipeline is missing right after it was created.
    pub fn pipeline(&mut self) -> Result<&mut ScenePipeline> {
        if self.scene.is_none() {
            let mut scene =
                ScenePipeline::new(self.gpu.clone()).context("creating the 3D render pipeline")?;
            scene.register(DepthOfFieldFeature::new(self.post_effects.clone()))?;
            scene.register(MotionBlurFeature::new(self.post_effects.clone()))?;
            scene.register(SpatialAaFeature::new(self.post_effects.clone()))?;
            scene.register(TemporalResolveFeature::new(self.temporal.clone()))?;
            // One registry: clouds order themselves after aerial perspective
            // and fog after the clouds.
            let mut scattering = engine_render_pipeline::FeatureRegistry::default();
            engine_render_pipeline::atmosphere::register_features(
                &mut scattering,
                &self.atmosphere,
            )?;
            engine_render_pipeline::clouds::register_features(&mut scattering, &self.clouds)?;
            engine_render_pipeline::fog::register_features(&mut scattering, &self.fog)?;
            scene.add_features(scattering)?;
            self.scene = Some(scene);
        }
        #[allow(clippy::expect_used)] // Invariant: the branch above filled it.
        let scene = self.scene.as_mut().expect("created above");
        Ok(scene)
    }

    /// Release a view's native targets and authored indirect resource reference.
    pub fn forget_view(&mut self, view: ViewId) {
        if let Some(scene) = &mut self.scene {
            scene.forget_view(view);
        }
        let _ = self.temporal.set(view, None);
        self.indirect.forget_view(view);
    }

    /// Advance the GPU particle simulation by one scene tick.
    ///
    /// Call this once after each scene tick with that tick's
    /// [`Runtime::extract_particles`](engine_project::Runtime::extract_particles)
    /// frame. It is the only way the simulation advances: `render_scene`,
    /// `render_eyes`, `render_generated` and `present_generated` only draw the
    /// current pools, so several views of one tick, repeated redraws between
    /// ticks and DLSS Frame Generation presentations never simulate again. A
    /// repeated `frame.tick` is a no-op (the report says `advanced: false`),
    /// a frame before the first tick (`dt == 0`) does nothing, and a step
    /// longer than `engine_project::particles::MAX_PARTICLE_DT` is clamped.
    /// The pipeline is created on first use only when there is something to
    /// simulate. See docs/rendering-particles.md.
    ///
    /// # Errors
    ///
    /// Returns an error if the pipeline cannot be created, an emitter texture cannot be
    /// uploaded or the particle step fails.
    ///
    /// # Panics
    ///
    /// Only if an internal invariant is broken; see [`Self::pipeline`].
    pub fn advance_particles(&mut self, frame: &ParticleFrame) -> Result<ParticleTickReport> {
        if frame.emitters.is_empty() && self.scene.is_none() {
            return Ok(ParticleTickReport {
                tick: frame.tick,
                ..Default::default()
            });
        }
        let textures = self.particle_textures.sync(&self.gpu, frame)?;
        let (report, skipped) = particles::advance(self.pipeline()?, frame, textures)?;
        if report.advanced || !skipped.is_empty() {
            self.skipped_particle_emitters = skipped;
        }
        Ok(report)
    }

    /// Emitters the last simulated tick skipped because their world transform
    /// made them degenerate (for example a zero-scaled entity).
    pub fn skipped_particle_emitters(&self) -> &[String] {
        &self.skipped_particle_emitters
    }

    /// The particle clock and live emitters; `None` before the 3D pipeline exists.
    pub fn particle_report(&self) -> Option<ParticleReport> {
        self.scene.as_ref().map(ScenePipeline::particle_report)
    }

    /// Prepare and add render features (for example from a
    /// [`PipelineFeatures`] resource). Names must not clash with registered
    /// features; nothing is added on failure.
    ///
    /// # Errors
    ///
    /// Returns an error if the pipeline cannot be created, a feature cannot be prepared or
    /// added, or the GPU reports a failure.
    ///
    /// # Panics
    ///
    /// Only if an internal invariant is broken; see [`Self::pipeline`].
    pub fn set_features(&mut self, features: PipelineFeatures) -> Result<()> {
        if features.0.is_empty() {
            return Ok(());
        }
        self.pipeline()?.add_features(features.0)?;
        self.gpu.check_errors().map_err(Error::external)
    }

    /// Whether registered (non-built-in) overlay features exist.
    fn has_overlay_features(&self) -> bool {
        self.scene.as_ref().is_some_and(|scene| {
            scene.registry().descriptors().any(|d| {
                matches!(d.stage, Stage::Overlay | Stage::Composite) && d.name != names::SPRITES
            })
        })
    }

    fn presentation_blocker(&self, frame: &SceneRenderFrame) -> Option<String> {
        let overrides = FeatureOverrides(
            frame
                .camera3d
                .as_ref()
                .map(|c| c.camera.effective_render_features())
                .unwrap_or_default(),
        );
        let blocked = self.scene.as_ref()?.presentation_blockers(&overrides);
        (!blocked.is_empty()).then(|| {
            format!(
                "presentation features do not support replay on generated frames: {}",
                blocked.join(", ")
            )
        })
    }

    /// Apply the same retained UI/overlay/filter snapshot to a sequence of
    /// externally produced display images. This is also the late Frame
    /// Generation path, and can be used with synthetic generated images.
    ///
    /// # Errors
    ///
    /// Returns an error if a source and target size differ, the frame is invalid, or
    /// composition or the GPU fails.
    ///
    /// # Panics
    ///
    /// Only if the pipeline is missing right after it was created.
    pub fn composite_presentations(
        &mut self,
        frame: &SceneRenderFrame,
        outputs: &[PresentationOutput<'_>],
        world: Option<&World>,
    ) -> Result<RenderStats> {
        let overrides = FeatureOverrides(
            frame
                .camera3d
                .as_ref()
                .map(|c| c.camera.effective_render_features())
                .unwrap_or_default(),
        );
        for output in outputs {
            ensure!(
                output.source.size == output.target.size,
                "presentation input/output sizes must match"
            );
            self.sprites
                .validate_scene(frame, (output.target.size[0], output.target.size[1]))?;
        }
        self.pipeline()?;
        let copies = stream_copies(frame, &self.uploads.streams);
        #[allow(clippy::expect_used)] // Invariant: `pipeline` created it above.
        let scene = self.scene.as_mut().expect("created above");
        let sprites = &mut self.sprites;
        let mut last_report = None;
        let stats = scene.with_presentation_sequence(&overrides, |scene| {
            let mut stats = RenderStats::default();
            for output in outputs {
                let built =
                    sprites.build_overlay(frame, (output.target.size[0], output.target.size[1]))?;
                let mut host = DesktopHost {
                    sprites: &mut *sprites,
                    mode: SpriteMode::Over(built.into()),
                    stats: RenderStats::default(),
                    stream_copies: copies.clone(),
                    upscale: None,
                };
                last_report = Some(scene.render_overlay_over(
                    PresentationInput {
                        view: output.source.view,
                        size: output.source.size,
                    },
                    output.target,
                    world,
                    &overrides,
                    &mut host,
                )?);
                sprite::add_stats(&mut stats, host.stats);
            }
            Ok::<_, Error>(stats)
        })?;
        if let Some(report) = last_report {
            let late = status_of(&report, RenderPipelineState::Rendered, &overrides.0);
            if self.status.state == RenderPipelineState::Rendered {
                for feature in late
                    .features
                    .into_iter()
                    .filter(|f| matches!(f.stage.as_str(), "overlay" | "composite"))
                {
                    if let Some(current) = self
                        .status
                        .features
                        .iter_mut()
                        .find(|f| f.name == feature.name)
                    {
                        *current = feature;
                    } else {
                        self.status.features.push(feature);
                    }
                }
            } else {
                self.status = late;
            }
        }
        self.gpu.check_errors().map_err(Error::external)?;
        Ok(stats)
    }

    /// The persistent GPU texture of the external stream `name` (created at
    /// `size` on first use and when the size changes). Write into it (copy,
    /// `queue.write_texture` or render) between frames; materials and
    /// sprites referencing `stream:<name>` sample it.
    ///
    /// # Errors
    ///
    /// Returns an error if the stream cannot be created at `size`.
    pub fn stream_texture(&mut self, name: &str, size: [u32; 2]) -> Result<Arc<GpuTexture>> {
        Ok(self
            .uploads
            .streams
            .external(&self.gpu.device, name, size)?)
    }

    /// Resize the render target.
    ///
    /// # Errors
    ///
    /// Returns an error if a side is zero or exceeds the device limit, or the GPU reports a
    /// failure.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        ensure!(
            width > 0 && height > 0,
            "zero size is a suspended surface, not a render target"
        );
        let max = self.gpu.device.limits().max_texture_dimension_2d;
        ensure!(
            width <= max && height <= max,
            "render target exceeds device limit"
        );
        self.gpu.wait_idle().map_err(Error::external)?;
        if (self.info.width, self.info.height) != (width, height) {
            self.reset_temporal_history();
        }
        self.info.width = width;
        self.info.height = height;
        self.sprites.set_surface_size((width, height));
        self.gpu.check_errors().map_err(Error::external)
    }

    /// Sprite-device resource counters (tests and tools).
    pub fn sprite_resource_counts(&self) -> engine_render::ResourceCounts {
        self.sprites.device().counts()
    }
}

/// One frame of [`GpuRenderer::capture_generated`].
#[derive(Clone, Debug)]
pub struct CapturedFrame {
    /// `true` for NGX-generated frames, `false` for the real frame.
    pub generated: bool,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Tightly packed sRGB RGBA8 rows, top row first.
    pub rgba8: Vec<u8>,
}

#[cfg(test)]
mod tests;
