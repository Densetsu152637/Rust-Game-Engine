//! The 3D frame: per-view state, stage execution and host hooks.

use crate::builtin::mesh::{MeshRenderer, MeshViewState};
use crate::builtin::passes::{OutputPass, UpscalePass};
use crate::builtin::ssr::SsrPass;
use crate::context::{FeatureSetup, OutputTarget, PipelineLayouts};
use crate::error::{Context, Result, ensure};
use crate::feature::{FeatureBody, FeatureRegistry, PipelineFeature, Stage};
use crate::lighting::{LightingRenderer, ViewLighting};
use crate::particles::{
    ParticleEmitter, ParticleReadback, ParticleReport, ParticleTick, ParticleTickReport,
    ParticleViewReport,
};
use crate::shader::ShaderComposer;
use crate::shadows::ShadowAtlasConfig;
use crate::targets::{CompositeTargets, FrameTargets, Target};
use crate::view::{VIEW_UNIFORM_BYTES, ViewData, ViewHistory, ViewId};
use crate::visibility::{HiZIndirect, VisibilityReport};
use engine_render_hiz::{HiZKernel, HiZView};
use engine_render_wgpu::GpuContext;
use std::collections::HashMap;

mod host;
mod presentation;
mod readback;
mod setup;
mod shadow;
mod view;
mod view_stages;
mod view_targets;

pub use host::{HostStages, HostUpscale, NoHost, SceneFrame, SceneTextures, ViewReport};
use presentation::{finish_presentation, presentation_io};
pub use readback::{AutoExposureState, HdrImage};
pub use setup::builtin_registry;
use setup::layouts;

/// Stable names of the built-in features.
pub mod names {
    /// Prepare stage: the light cluster grid (compute). Disabled, every
    /// fragment loops over all uploaded local lights.
    pub const CLUSTERS: &str = "engine.lights.clusters";
    /// Shadow stage: shadow casters into the view's shadow atlas.
    pub const SHADOWS: &str = "engine.shadows";
    /// Prepass stage: world normals, when a running feature needs them.
    pub const NORMALS: &str = "engine.prepass.normals";
    /// Optional prepass of opaque material inputs for ray reconstruction.
    pub const RT_GUIDES: &str = "engine.prepass.rt_guides";
    /// Prepass stage: motion vectors, when a feature or the host needs them.
    pub const MOTION: &str = "engine.prepass.motion";
    /// Certified current-frame depth pass for camera Hi-Z culling.
    pub const HIZ_DEPTH: &str = "engine.hiz.depth";
    /// Opt-in current-frame Hi-Z queries and opaque indirect draws.
    pub const HIZ_VISIBILITY: &str = "engine.hiz.visibility";
    /// Opaque stage: opaque engine meshes (instanced).
    pub const OPAQUE: &str = "engine.opaque";
    /// OpaqueEffects stage: shaded normal, roughness, F0 and the opaque pass's
    /// specular of the built-in lit materials, for `engine.ssr`. Runs only
    /// while `engine.ssr` does.
    pub const SURFACE_MATERIAL: &str = "engine.surface_material";
    /// OpaqueEffects stage: screen-space reflections over the opaque scene
    /// colour. Disabled by default; superseded by [`RT_REFLECTIONS`].
    pub const SSR: &str = "engine.ssr";
    /// The hardware ray-traced reflection feature registered by the desktop
    /// host. Enabled in a view, it replaces `engine.ssr` there; the host enables it
    /// only when it can ray trace.
    pub const RT_REFLECTIONS: &str = "engine.rt.reflections";
    /// Transparent stage: blended engine meshes, back to front.
    pub const TRANSPARENT: &str = "engine.transparent";
    /// Transparent stage, after `engine.transparent`: GPU particle billboards
    /// (docs/rendering-particles.md). Turns itself on for views while any
    /// emitter holds spawned particles, unless the view disables it.
    pub const PARTICLES: &str = "engine.particles";
    /// Upscale stage: bilinear resample when render and output sizes differ.
    pub const UPSCALE: &str = "engine.upscale";
    /// Tonemap stage: the default output operator (linear clamp). Required.
    pub const OUTPUT: &str = "engine.output";
    /// PostProcess stage: exposure (manual or auto), bloom and HDR colour
    /// grading. Runs for views with [`crate::ViewData::post`] set.
    pub const POST: &str = "engine.post";
    /// Tonemap stage: tonemapping, vignette, grain and the target encode,
    /// superseding `engine.output`. Runs for views with
    /// [`crate::ViewData::post`] set.
    pub const TONEMAP: &str = "engine.tonemap";
    /// OpaqueEffects stage: projected decals onto scene depth, applied to
    /// the lit scene colour (docs/rendering-decals.md). Off by default; a
    /// non-empty [`crate::ViewData::decals`] turns it on.
    pub const DECALS: &str = "engine.decals";
    /// Opaque stage, before `engine.opaque`: the normal and roughness response
    /// of the decals, which the built-in lit material applies before it is lit
    /// (docs/rendering-decals.md). Off by default; a decal with such a response
    /// turns it on while [`DECALS`] is on.
    pub const DECALS_MATERIAL: &str = "engine.decals.material";
    /// Overlay stage: the host's 2D sprites/UI (a host-executed node).
    pub const SPRITES: &str = "engine.sprites";
}

struct ViewState {
    targets: Option<FrameTargets>,
    history: ViewHistory,
    mesh: MeshViewState,
    hiz_view: Option<HiZView>,
    hiz_active: bool,
    /// The certified occluder depth of this frame was written.
    hiz_depth_ready: bool,
    hiz_report: VisibilityReport,
    uniform: wgpu::Buffer,
    /// Light list, shadows, atlas, clusters and the `engine::view` groups.
    lighting: ViewLighting,
    shadow_work: shadow::ShadowWork,
    report: ViewReport,
    committed_report: Option<ViewReport>,
    final_hdr: Option<wgpu::Texture>,
    scene_index: usize,
    scene_readable: bool,
    committed_evaluation_id: Option<u64>,
    reset_next: bool,
    composite: Option<CompositeTargets>,
    /// Tonemapped, UI-free source retained across late presentation attempts.
    display_base: Option<Target>,
    committed_view: Option<ViewData>,
}

impl ViewState {
    fn new(gpu: &GpuContext, layouts: &PipelineLayouts, lighting: &LightingRenderer) -> Self {
        let uniform = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("engine view"),
            size: VIEW_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lighting = ViewLighting::new(gpu, layouts, lighting, &uniform);
        Self {
            targets: None,
            history: ViewHistory::default(),
            mesh: MeshViewState::default(),
            hiz_view: None,
            hiz_active: false,
            hiz_depth_ready: false,
            hiz_report: VisibilityReport::default(),
            uniform,
            lighting,
            shadow_work: shadow::ShadowWork::default(),
            report: ViewReport::default(),
            committed_report: None,
            final_hdr: None,
            scene_index: 0,
            scene_readable: false,
            committed_evaluation_id: None,
            reset_next: false,
            composite: None,
            display_base: None,
            committed_view: None,
        }
    }
}

/// View id of the overlay-only state used for frames without a 3D view.
const OVERLAY_ONLY: ViewId = ViewId(u64::MAX);

/// The 3D renderer: registered features plus built-ins, per-view state,
/// and stage execution. Built on a shared [`GpuContext`].
///
/// ```no_run
/// use engine_render_pipeline::{GpuContext, ScenePipeline};
///
/// let gpu = pollster::block_on(GpuContext::headless())?;
/// let pipeline = ScenePipeline::new(gpu)?;
/// # drop(pipeline);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct ScenePipeline {
    gpu: GpuContext,
    layouts: PipelineLayouts,
    composer: ShaderComposer,
    registry: FeatureRegistry,
    post: std::sync::Arc<crate::post::PostShared>,
    decals: std::sync::Arc<crate::decals::DecalShared>,
    particles: std::sync::Arc<crate::particles::ParticleShared>,
    mesh: MeshRenderer,
    hiz: Option<(HiZKernel, HiZIndirect)>,
    output: OutputPass,
    composite_copy: OutputPass,
    upscale: UpscalePass,
    ssr: SsrPass,
    views: HashMap<ViewId, ViewState>,
    next_evaluation_id: u64,
    indirect: HashMap<ViewId, std::sync::Arc<crate::indirect::IndirectScene>>,
    shadow_alignment: u32,
    lighting: LightingRenderer,
    atlas: ShadowAtlasConfig,
    shadow_culling: bool,
    shadow_timing: bool,
    presentation_sequence: bool,
    presentation_sequence_features: Vec<usize>,
}

impl ScenePipeline {
    /// Create the pipeline and its built-in features on `gpu`.
    ///
    /// # Errors
    ///
    /// Returns an error if a built-in pipeline or feature cannot be created, for
    /// example on a GPU validation error.
    pub fn new(gpu: GpuContext) -> Result<Self> {
        let device = &gpu.device;
        let layouts = layouts(device);
        let mesh = MeshRenderer::new(&gpu, &layouts).context("creating the built-in mesh path")?;
        let hiz = HiZKernel::new(&gpu).ok().and_then(|kernel| {
            HiZIndirect::new(&gpu)
                .ok()
                .map(|indirect| (kernel, indirect))
        });
        let output = OutputPass::new(device)?;
        let composite_copy = OutputPass::new(device)?;
        let upscale = UpscalePass::new(device)?;
        let ssr = SsrPass::new(device, &layouts.view)
            .context("creating the screen-space reflection pass")?;
        let mut registry = builtin_registry()?;
        let composer = ShaderComposer::new();
        let post = std::sync::Arc::new(crate::post::PostShared::default());
        crate::post::install(
            &mut registry,
            &FeatureSetup {
                gpu: &gpu,
                layouts: &layouts,
                composer: &composer,
            },
            post.clone(),
        )
        .context("creating the post-processing stack")?;
        let decals = std::sync::Arc::new(crate::decals::DecalShared::default());
        crate::decals::install(
            &mut registry,
            &FeatureSetup {
                gpu: &gpu,
                layouts: &layouts,
                composer: &composer,
            },
            decals.clone(),
        )
        .context("creating the decal passes")?;
        let particles = std::sync::Arc::new(
            crate::scoped(&gpu.device, || {
                crate::particles::ParticleShared::new(&FeatureSetup {
                    gpu: &gpu,
                    layouts: &layouts,
                    composer: &composer,
                })
            })
            .context("creating the particle passes")?,
        );
        crate::particles::install(&mut registry, particles.clone())
            .context("registering the particle pass")?;
        let lighting = LightingRenderer::new(&gpu).context("creating the lighting passes")?;
        let shadow_alignment = device.limits().min_uniform_buffer_offset_alignment.max(16);
        Ok(Self {
            gpu,
            layouts,
            composer,
            registry,
            post,
            decals,
            particles,
            mesh,
            hiz,
            output,
            composite_copy,
            upscale,
            ssr,
            views: HashMap::new(),
            next_evaluation_id: 0,
            indirect: HashMap::new(),
            shadow_alignment,
            lighting,
            atlas: ShadowAtlasConfig::default(),
            shadow_culling: false,
            shadow_timing: false,
            presentation_sequence: false,
            presentation_sequence_features: Vec::new(),
        })
    }

    /// Disable mesh grouping for a one-draw-per-instance reference render.
    /// Grouping defaults to enabled. Hi-Z can fall back to direct rendering
    /// when the reference plan exceeds its indirect batch limit.
    pub fn set_mesh_batching(&mut self, enabled: bool) {
        self.mesh.batching = enabled;
    }

    /// Enable per-view dirty instance uploads and persistent Hi-Z scratch.
    /// Defaults to full uploads. Switching off releases caches on the next view update.
    pub fn set_incremental_uploads(&mut self, enabled: bool) {
        self.mesh.incremental = enabled;
    }

    /// Instance writes and buffer allocations at the most recent mesh preparation.
    pub fn instance_uploads(&self, view: ViewId) -> Option<crate::instance_upload::UploadStats> {
        self.views.get(&view).map(|state| state.mesh.upload_stats)
    }

    /// Shadow atlas page size and page budget of every view.
    pub fn shadow_atlas(&self) -> ShadowAtlasConfig {
        self.atlas
    }

    /// Replace the shadow atlas configuration.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for an invalid `config`,
    /// which leaves the previous one.
    pub fn set_shadow_atlas(&mut self, config: ShadowAtlasConfig) -> Result<()> {
        config.validate()?;
        self.atlas = config;
        Ok(())
    }

    /// The device context the pipeline was built on.
    pub fn gpu(&self) -> &GpuContext {
        &self.gpu
    }

    /// The bind group layouts features build against.
    pub fn layouts(&self) -> &PipelineLayouts {
        &self.layouts
    }

    /// Engine WGSL modules; register feature modules here before
    /// registering the features that compose against them.
    pub fn composer_mut(&mut self) -> &mut ShaderComposer {
        &mut self.composer
    }

    /// The WGSL composer with the engine modules.
    pub fn composer(&self) -> &ShaderComposer {
        &self.composer
    }

    /// The registered features.
    pub fn registry(&self) -> &FeatureRegistry {
        &self.registry
    }

    /// Register and prepare one feature.
    ///
    /// # Errors
    ///
    /// Returns the registration errors of [`FeatureRegistry::register`] and the
    /// failures of [`Self::add_features`].
    pub fn register(&mut self, feature: impl PipelineFeature) -> Result<()> {
        let mut registry = FeatureRegistry::default();
        registry.register(feature)?;
        self.add_features(registry)
    }

    /// Prepare every feature of `features` on this device, then add them.
    /// Fails without changes on a preparation error or a name conflict.
    /// During presentation, scene-only features may still be appended (for
    /// example lazy RT prepasses). Existing participant indices remain stable;
    /// adding presentation features would change the pinned set and is rejected.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Context`](crate::Error::Context) naming a feature whose
    /// `prepare` fails, and [`Error::Invalid`](crate::Error::Invalid) for presentation
    /// features during a presentation sequence or a conflict found by
    /// [`FeatureRegistry::absorb`].
    pub fn add_features(&mut self, mut features: FeatureRegistry) -> Result<()> {
        ensure!(
            !self.presentation_sequence
                || features
                    .descriptors()
                    .all(|d| !matches!(d.stage, Stage::Overlay | Stage::Composite)),
            "cannot register presentation features during a presentation sequence"
        );
        let setup = FeatureSetup {
            gpu: &self.gpu,
            layouts: &self.layouts,
            composer: &self.composer,
        };
        for registered in &mut features.features {
            if let FeatureBody::Owned(feature) = &mut registered.body {
                let name = registered.descriptor.name.clone();
                crate::scoped(&self.gpu.device, || Ok(feature.prepare(&setup)?))
                    .with_context(|| format!("preparing render feature {name}"))?;
                registered.prepared = true;
            }
        }
        self.registry.absorb(features)
    }

    /// What the decal pass did for `view` in its last encoded frame: absent
    /// until `engine.decals` has run for the view, and after the view closes.
    pub fn decal_report(&self, view: ViewId) -> Option<crate::DecalReport> {
        self.decals.reports.lock().ok()?.get(&view).copied()
    }

    /// Opt into per-view cosmetic limits and optional compute pass batching.
    /// Pass `None` to restore the original behavior without resetting pools.
    ///
    /// # Errors
    ///
    /// Returns an error if the shared particle state is poisoned.
    pub fn set_particle_budget(
        &mut self,
        budget: Option<crate::particles::ParticleBudget>,
    ) -> Result<()> {
        self.particles.set_budget(budget)
    }

    /// Request half resolution for these IDs. Only soft alpha emitters also
    /// listed as cosmetics in the active particle budget qualify. Pass an empty
    /// set (the default) to restore full resolution without resetting simulation.
    ///
    /// # Errors
    ///
    /// Returns an error if the shared particle state is poisoned.
    pub fn set_half_resolution_particles(
        &mut self,
        ids: std::collections::BTreeSet<String>,
    ) -> Result<()> {
        self.particles.set_half_resolution(ids)
    }

    /// Advance the GPU particle simulation by one scene tick.
    ///
    /// This is the only call that simulates. It records and submits its own
    /// compute work and is independent of rendering: rendering any number of
    /// views, eyes or presentations of the same tick (including DLSS Frame
    /// Generation presentations) reads the pools without advancing them. A
    /// `tick.id` equal to the last simulated one is a no-op (the report says
    /// `advanced: false`); any other id advances by `tick.dt`. When `tick.origin`
    /// differs from the last one, live particles are first moved into the new local
    /// frame, once, also for a repeated id. `emitters` is
    /// the complete live set: emitters missing from it are freed. All input is
    /// validated first, so an error changes nothing. See
    /// docs/rendering-particles.md.
    ///
    /// # Errors
    ///
    /// Returns an error if the tick or an emitter is invalid or the particle pools
    /// cannot be created.
    pub fn advance_particles(
        &mut self,
        tick: ParticleTick,
        emitters: &[ParticleEmitter],
    ) -> Result<ParticleTickReport> {
        self.particles.advance(&tick, emitters)
    }

    /// Simulated and repeated tick counts, and the live emitters.
    pub fn particle_report(&self) -> ParticleReport {
        self.particles.report()
    }

    /// What `engine.particles` drew for `view` in its last encoded frame;
    /// absent until it has run for the view, and after the view closes or the
    /// feature is off for it.
    pub fn particle_view_report(&self, view: ViewId) -> Option<ParticleViewReport> {
        self.particles.view_report(view)
    }

    /// Blocking readback of one emitter's pool, counters and draw arguments, for
    /// tests and tools. `None` when no live emitter has `id`.
    ///
    /// # Errors
    ///
    /// Returns an error if the GPU readback fails.
    pub fn read_particles(&self, id: &str) -> Result<Option<ParticleReadback>> {
        self.particles.read_back(id)
    }

    /// Blocking readback of the pool slots one emitter draws, in draw order, for
    /// tests and tools: slot order after a tick, and back to front for the last
    /// rendered view when the emitter is alpha blended. `None` when no live
    /// emitter has `id`.
    ///
    /// # Errors
    ///
    /// Returns an error if the GPU readback fails.
    pub fn read_particle_order(&self, id: &str) -> Result<Option<Vec<u32>>> {
        self.particles.read_order(id)
    }

    /// The report of the last frame of `view`.
    pub fn view_report(&self, view: ViewId) -> Option<&ViewReport> {
        self.views.get(&view).map(|s| &s.report)
    }

    /// Last frame's unjittered view-projection of `view` as the next frame
    /// will see it (`current` on the first frame or with `reset`).
    pub fn previous_clip_from_world(
        &self,
        view: ViewId,
        current: glam::Mat4,
        reset: bool,
    ) -> glam::Mat4 {
        self.views
            .get(&view)
            .map_or(current, |state| state.history.previous(current, reset))
    }

    /// Drop a view's targets and history (for example a closed viewport).
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the post-processing readback lock.
    pub fn forget_view(&mut self, view: ViewId) {
        for entry in &mut self.registry.features {
            if let FeatureBody::Owned(feature) = &mut entry.body {
                feature.forget_view(view);
            }
        }
        self.indirect.remove(&view);
        self.views.remove(&view);
    }

    /// Last submitted scene evaluation for this view; unaffected by late UI failure.
    pub fn committed_scene_id(&self, view: ViewId) -> Option<u64> {
        self.views
            .get(&view)
            .and_then(|state| state.committed_evaluation_id)
    }

    /// Whether the last submitted scene discarded prior temporal inputs.
    pub fn committed_scene_reset(&self, view: ViewId) -> Option<bool> {
        self.views
            .get(&view)?
            .committed_view
            .as_ref()
            .map(|view| view.reset_history)
    }

    /// Configure native material IBL for one view. None restores legacy ambient.
    /// Rejected settings leave the prior configuration unchanged. Resources must
    /// belong to this pipeline device; replacement releases stale material groups.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for the presentation-only
    /// view, a device whose limits or capabilities do not support material IBL, or
    /// resources of another device.
    pub fn set_indirect(
        &mut self,
        view: ViewId,
        scene: Option<std::sync::Arc<crate::indirect::IndirectScene>>,
    ) -> Result<()> {
        ensure!(
            view != OVERLAY_ONLY,
            "presentation-only view cannot receive scene IBL"
        );
        if let Some(scene) = scene {
            if self
                .indirect
                .get(&view)
                .is_some_and(|current| std::sync::Arc::ptr_eq(current, &scene))
            {
                return Ok(());
            }
            crate::indirect::check_material_limits(&self.gpu.device.limits())?;
            crate::indirect::check_capabilities(&self.gpu)?;
            ensure!(
                self.layouts.indirect_material.is_some(),
                "indirect material layout unavailable"
            );
            ensure!(
                scene.resources().device() == &self.gpu.device,
                "indirect resources belong to another device"
            );
            self.indirect.insert(view, scene);
        } else if self.indirect.remove(&view).is_none() {
            return Ok(());
        }
        if let Some(state) = self.views.get_mut(&view) {
            state.mesh.invalidate_material_bindings();
        }
        Ok(())
    }

    /// Blocking readback diagnostic of `view`'s last compacted opaque camera
    /// draws, for tests and tooling: the survivor count the GPU wrote into
    /// every indirect command, and a depth-disabled replay of those exact
    /// commands at render size. `None` when the last frame used the direct
    /// path.
    ///
    /// # Errors
    ///
    /// Returns an error if replaying the draws or reading the GPU buffers back fails.
    pub fn visibility_diagnostic(
        &self,
        view: ViewId,
    ) -> Result<Option<crate::visibility::VisibilityDiagnostic>> {
        use crate::visibility::diagnostic::{read_rgba8, read_survivors};
        let Some(state) = self.views.get(&view) else {
            return Ok(None);
        };
        let (Some(output), Some(targets)) = (state.mesh.indirect_output(), &state.targets) else {
            return Ok(None);
        };
        let size = targets.render_size;
        let image = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("engine hiz diagnostic image"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let image_view = image.create_view(&Default::default());
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("engine hiz diagnostic"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("engine hiz diagnostic"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &image_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.mesh.draw_visibility_diagnostic(
                &mut pass,
                state.lighting.bind_group(),
                &state.mesh,
            )?;
        }
        self.gpu.queue.submit([encoder.finish()]);
        Ok(Some(crate::visibility::VisibilityDiagnostic {
            size,
            batches: read_survivors(&self.gpu, output)?,
            rgba: read_rgba8(&self.gpu, &image)?,
        }))
    }

    /// Render-size targets of `view`'s last frame.
    pub fn targets(&self, view: ViewId) -> Option<&FrameTargets> {
        self.views.get(&view)?.targets.as_ref()
    }

    /// Render one view: scene stages at the render size, upscale, HDR post,
    /// the output operator into `target`, then overlays. Invalid view, light
    /// or mesh data fails before anything is submitted.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for invalid view, light or
    /// mesh data, [`Error::Context`](crate::Error::Context) naming a failed feature or
    /// host overlay node, and the errors of GPU validation and the other host hooks.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the post-processing readback lock, or
    /// if the pipeline selected a scene scratch image it never allocated.
    pub fn render_view(
        &mut self,
        frame: &SceneFrame<'_>,
        target: &OutputTarget,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        self.render_view_with_visibility(frame, target, host, None)
    }
}
