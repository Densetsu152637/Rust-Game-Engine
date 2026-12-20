//! The 3D frame: per-view state, stage execution and host hooks.

use crate::builtin::mesh::{MeshPreparation, MeshRenderer, MeshViewState, SceneMesh};
use crate::builtin::passes::{OutputJob, OutputPass, UpscalePass};
use crate::builtin::ssr::{SsrJob, SsrPass};
use crate::context::{
    FeatureContext, FeatureSetup, FrameIo, HdrSource, OutputTarget, PipelineLayouts,
    PresentationInput,
};
use crate::error::{BoxResult, Context, Error, Result, bail, ensure};
use crate::feature::{
    Activity, FeatureBody, FeatureDescriptor, FeatureRegistry, PipelineFeature, ResolvedFeatures,
    Stage,
};
use crate::instancing::DrawStats;
use crate::lighting::{LightingFrame, LightingRenderer, LightingReport, ViewLighting};
use crate::lights::LightList;
use crate::overlay::run_presentation;
use crate::particles::{
    ParticleEmitter, ParticleReadback, ParticleReport, ParticleTick, ParticleTickReport,
    ParticleViewReport,
};
use crate::shader::ShaderComposer;
use crate::shadows::ShadowAtlasConfig;
use crate::ssr::SsrSettings;
use crate::targets::{CompositeTargets, FrameTargets, Target};
use crate::view::{Presentation, VIEW_UNIFORM_BYTES, ViewData, ViewHistory, ViewId, Viewport};
use crate::visibility::{
    HiZIndirect, MAX_INDIRECT_BATCHES, MAX_INDIRECT_INSTANCES, MeshVisibility, VisibilityReport,
};
use bevy_ecs::world::World;
use engine_render_hiz::{HiZKernel, HiZView};
use engine_render_wgpu::GpuContext;
use std::collections::HashMap;

/// Stable names of the built-in features.
pub mod names {
    /// Prepare stage: the light cluster grid (compute). Disabled, every
    /// fragment loops over all uploaded local lights.
    pub const CLUSTERS: &str = "engine.lights.clusters";
    /// Shadow stage: shadow casters into the view's shadow atlas.
    pub const SHADOWS: &str = "engine.shadows";
    /// Prepass stage: world normals, when a running feature needs them.
    pub const NORMALS: &str = "engine.prepass.normals";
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
    /// Overlay stage: the host's 2D sprites/UI (a host-executed node).
    pub const SPRITES: &str = "engine.sprites";
}

/// Host-side work interleaved with the pipeline's stages.
pub trait HostStages {
    /// Called after the Transparent stage, once render-size scene colour,
    /// depth and (when needed) motion are complete and submitted. Return
    /// [`HostUpscale::Upscaled`] with an output-size HDR view to replace the
    /// Upscale stage (DLSS), [`HostUpscale::NotHandled`] to run it, or
    /// [`HostUpscale::Abort`] to stop this view's frame without output.
    fn upscale(&mut self, _gpu: &GpuContext, _scene: &SceneTextures<'_>) -> BoxResult<HostUpscale> {
        Ok(HostUpscale::NotHandled)
    }

    /// Ordered painter items of a host node. None retains whole-node execution.
    fn overlay_items(
        &mut self,
        _node: &str,
        _view: &ViewData,
    ) -> BoxResult<Option<Vec<crate::OverlayItem>>> {
        Ok(None)
    }

    /// Initialize the host's shared painter stream before any producer draws.
    fn begin_overlay(&mut self, _gpu: &GpuContext, _target: &OutputTarget) -> BoxResult<()> {
        Ok(())
    }

    fn overlay_batch(
        &mut self,
        _node: &str,
        _gpu: &GpuContext,
        _target: &OutputTarget,
        _batch: crate::OverlayBatch<'_>,
    ) -> BoxResult<()> {
        bail!("ordered host overlay did not implement overlay_batch")
    }

    /// Execute a host overlay node (for example [`names::SPRITES`]) into
    /// `target`. Earlier stage work is already submitted.
    fn overlay(&mut self, _node: &str, _gpu: &GpuContext, _target: &OutputTarget) -> BoxResult<()> {
        Ok(())
    }
}

/// A host without stage hooks.
pub struct NoHost;
impl HostStages for NoHost {}

/// What the host's upscale hook did.
pub enum HostUpscale {
    NotHandled,
    /// An output-size `Rgba16Float`-compatible HDR view the rest of the
    /// frame reads.
    Upscaled(wgpu::TextureView),
    Abort,
}

/// Render-size scene textures handed to [`HostStages::upscale`].
pub struct SceneTextures<'a> {
    pub hdr: &'a Target,
    pub depth: &'a Target,
    pub motion: Option<&'a Target>,
    /// Effective reset, including an earlier aborted attempt or resize.
    pub reset_history: bool,
    pub render_size: [u32; 2],
    pub output_size: [u32; 2],
}

/// Everything one view renders this frame.
pub struct SceneFrame<'a> {
    pub view: &'a ViewData,
    pub meshes: &'a [SceneMesh<'a>],
    pub lights: &'a LightList,
    pub world: Option<&'a World>,
}

/// What one view's frame did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewReport {
    pub view: Option<ViewId>,
    /// Unique per-view scene evaluation attempt; absent for overlay-only work.
    pub evaluation_id: Option<u64>,
    /// Mesh draws submitted to the built-in path.
    pub draws: usize,
    /// Instanced draw calls and instances (built-ins and features that
    /// called [`FeatureContext::record_draws`]).
    pub draw_calls: usize,
    pub instances: usize,
    pub features: ResolvedFeatures,
    /// Light culling, clustering and shadow allocation of the frame.
    pub lighting: LightingReport,
    /// The host aborted the frame in its upscale hook.
    pub aborted: bool,
    /// Optional Hi-Z camera visibility outcome for the scene view.
    pub visibility: VisibilityReport,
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

fn layouts(device: &wgpu::Device) -> PipelineLayouts {
    let all = wgpu::ShaderStages::VERTEX_FRAGMENT | wgpu::ShaderStages::COMPUTE;
    let storage = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: all,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let texture = |binding, sample_type, view_dimension| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: all,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension,
            multisampled: false,
        },
        count: None,
    };
    let dynamic_uniform = |binding, size| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: true,
            min_binding_size: wgpu::BufferSize::new(size),
        },
        count: None,
    };
    let float = wgpu::TextureSampleType::Float { filterable: true };
    let d2 = wgpu::TextureViewDimension::D2;
    let [
        clusters,
        cluster_lights,
        shadow_sampler,
        screen_shadow,
        screen_ao,
        screen_indirect,
        screen_reflection,
    ] = crate::lighting::view_layout_entries(all);
    PipelineLayouts {
        view: device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine::view"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: all,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(VIEW_UNIFORM_BYTES),
                    },
                    count: None,
                },
                storage(1),
                storage(2),
                texture(
                    3,
                    wgpu::TextureSampleType::Depth,
                    wgpu::TextureViewDimension::D2Array,
                ),
                clusters,
                cluster_lights,
                shadow_sampler,
                screen_shadow,
                screen_ao,
                screen_indirect,
                screen_reflection,
            ],
        }),
        instances: device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine::mesh instances"),
            entries: &[storage(0)],
        }),
        material_textures: device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine::material textures"),
            entries: &[
                texture(0, float, d2),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: all,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture(2, float, d2),
                texture(3, float, d2),
            ],
        }),
        material_params: device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine::material uniforms"),
            entries: &[dynamic_uniform(0, 32), dynamic_uniform(2, 16)],
        }),
        indirect_material: crate::indirect::material_layouts(device),
    }
}

/// The built-in features in registration order (no device needed).
pub fn builtin_registry() -> Result<FeatureRegistry> {
    let mut registry = FeatureRegistry::default();
    for descriptor in [
        FeatureDescriptor::new(names::CLUSTERS, Stage::Prepare),
        FeatureDescriptor::new(names::SHADOWS, Stage::Shadow),
        FeatureDescriptor::new(names::NORMALS, Stage::Prepass),
        FeatureDescriptor::new(names::MOTION, Stage::Prepass),
        FeatureDescriptor::new(names::HIZ_DEPTH, Stage::OccluderDepth),
        FeatureDescriptor::new(names::HIZ_VISIBILITY, Stage::Visibility).disabled_by_default(),
        FeatureDescriptor::new(names::OPAQUE, Stage::Opaque),
        FeatureDescriptor::new(names::SURFACE_MATERIAL, Stage::OpaqueEffects).before(names::SSR),
        FeatureDescriptor::new(names::SSR, Stage::OpaqueEffects)
            .after(names::SURFACE_MATERIAL)
            .disabled_by_default(),
        FeatureDescriptor::new(names::TRANSPARENT, Stage::Transparent),
        crate::decals::descriptor(),
        crate::particles::descriptor(),
        FeatureDescriptor::new(names::UPSCALE, Stage::Upscale),
        FeatureDescriptor::new(names::POST, Stage::PostProcess).disabled_by_default(),
        FeatureDescriptor::new(names::OUTPUT, Stage::Tonemap).required(),
        FeatureDescriptor::new(names::TONEMAP, Stage::Tonemap)
            .after(names::OUTPUT)
            .disabled_by_default(),
    ] {
        registry.insert(descriptor, FeatureBody::Builtin)?;
    }
    registry.insert(
        FeatureDescriptor::new(names::SPRITES, Stage::Overlay).replayable(),
        FeatureBody::Host,
    )?;
    Ok(registry)
}

/// View id of the overlay-only state used for frames without a 3D view.
const OVERLAY_ONLY: ViewId = ViewId(u64::MAX);

/// The 3D renderer: registered features plus built-ins, per-view state,
/// and stage execution. Built on a shared [`GpuContext`].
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
    presentation_sequence: bool,
    presentation_sequence_features: Vec<usize>,
}

impl ScenePipeline {
    /// Create the pipeline and its built-in features on `gpu`.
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
        let ssr = SsrPass::new(device).context("creating the screen-space reflection pass")?;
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
        .context("creating the decal pass")?;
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
            presentation_sequence: false,
            presentation_sequence_features: Vec::new(),
        })
    }

    /// Shadow atlas page size and page budget of every view.
    pub fn shadow_atlas(&self) -> ShadowAtlasConfig {
        self.atlas
    }

    pub fn set_shadow_atlas(&mut self, config: ShadowAtlasConfig) -> Result<()> {
        config.validate()?;
        self.atlas = config;
        Ok(())
    }

    pub fn gpu(&self) -> &GpuContext {
        &self.gpu
    }

    pub fn layouts(&self) -> &PipelineLayouts {
        &self.layouts
    }

    /// Engine WGSL modules; register feature modules here before
    /// registering the features that compose against them.
    pub fn composer_mut(&mut self) -> &mut ShaderComposer {
        &mut self.composer
    }

    pub fn composer(&self) -> &ShaderComposer {
        &self.composer
    }

    pub fn registry(&self) -> &FeatureRegistry {
        &self.registry
    }

    /// Register and prepare one feature.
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

    /// Advance the GPU particle simulation by one scene tick.
    ///
    /// This is the only call that simulates. It records and submits its own
    /// compute work and is independent of rendering: rendering any number of
    /// views, eyes or presentations of the same tick (including DLSS Frame
    /// Generation presentations) reads the pools without advancing them. A
    /// `tick.id` equal to the last simulated one is a no-op (the report says
    /// `advanced: false`); any other id advances by `tick.dt`. `emitters` is
    /// the complete live set: emitters missing from it are freed. All input is
    /// validated first, so an error changes nothing. See
    /// docs/rendering-particles.md.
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

    /// Blocking readback of one emitter's pool and counters, for tests and
    /// tools. `None` when no live emitter has `id`.
    pub fn read_particles(&self, id: &str) -> Result<Option<ParticleReadback>> {
        self.particles.read_back(id)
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
    pub fn render_view(
        &mut self,
        frame: &SceneFrame<'_>,
        target: &OutputTarget,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        self.render_view_with_visibility(frame, target, host, None)
    }

    /// Opt-in camera visibility input, in exact `frame.meshes` order. Without
    /// metadata the legacy direct path remains active, even when a camera
    /// requests the disabled-by-default Hi-Z feature.
    pub fn render_view_with_visibility(
        &mut self,
        frame: &SceneFrame<'_>,
        target: &OutputTarget,
        host: &mut dyn HostStages,
        visibility: Option<&[MeshVisibility]>,
    ) -> Result<ViewReport> {
        let view = frame.view;
        view.validate()?;
        frame.lights.validate()?;
        ensure!(
            view.id != OVERLAY_ONLY,
            "view id {} is reserved",
            OVERLAY_ONLY.0
        );
        let v = target.viewport;
        ensure!(
            v.width == view.output_size[0]
                && v.height == view.output_size[1]
                && v.x + v.width <= target.size[0]
                && v.y + v.height <= target.size[1],
            "the target viewport must lie inside the target and match the view's output size"
        );
        if let Some(post) = &view.post {
            post.validate()?;
        }
        // Post settings turn the post stack on unless the view says otherwise.
        let mut overrides = view.features.clone();
        if view.post.is_some() {
            for name in [names::POST, names::TONEMAP] {
                overrides.0.entry(name.to_owned()).or_insert(true);
            }
        }
        if view.ssr.is_some() {
            overrides.0.entry(names::SSR.to_owned()).or_insert(true);
        }
        // Decals turn their pass on unless the view says otherwise.
        if !view.decals.is_empty() {
            overrides.0.entry(names::DECALS.to_owned()).or_insert(true);
        }
        // Particles draw while any emitter has spawned, unless the view says otherwise.
        if self.particles.has_particles() {
            overrides
                .0
                .entry(names::PARTICLES.to_owned())
                .or_insert(true);
        }
        let mut resolved = self.registry.resolve(&overrides);
        if !resolved.is_enabled(names::DECALS)
            && let Ok(mut reports) = self.decals.reports.lock()
        {
            reports.remove(&view.id);
        }
        if !resolved.is_enabled(names::PARTICLES) {
            self.particles.forget_view(view.id);
        }
        // The traced settings of a view that runs screen-space reflections;
        // zero intensity runs neither the surface-material pass nor the trace.
        let ssr = resolved
            .is_enabled(names::SSR)
            .then(|| view.ssr.unwrap_or_default())
            .filter(|settings| settings.intensity > 0.0);
        let needs = self.registry.needs(&resolved).union(view.host_needs);
        let device = self.gpu.device.clone();
        let queue = self.gpu.queue.clone();
        let layouts = &self.layouts;
        let gpu = &self.gpu;
        let lighting = &self.lighting;
        let state = self
            .views
            .entry(view.id)
            .or_insert_with(|| ViewState::new(gpu, layouts, lighting));

        self.next_evaluation_id = self
            .next_evaluation_id
            .checked_add(1)
            .context("scene evaluation ID exhausted")?;
        let evaluation_id = self.next_evaluation_id;
        let resized = state.targets.as_ref().is_some_and(|targets| {
            targets.render_size != view.render_size || targets.output_size != view.output_size
        });
        state.scene_readable = false;
        state.final_hdr = None;
        // The attempt will rewrite view uniforms and lighting bindings. A retained
        // display source from an earlier scene can no longer be composited safely.
        state.committed_view = None;
        state.committed_report = None;
        if resized {
            state.scene_index = 0;
        }
        let mut effective_view = view.clone();
        effective_view.reset_history |= state.reset_next || resized;
        let view = &effective_view;
        if view.reset_history {
            reset_feature_histories(&mut self.registry, view.id);
        }

        let indirect = self.indirect.get(&view.id);
        if view.reset_history && indirect.is_some() {
            state.mesh.invalidate_material_bindings();
        }
        // CPU validation and uploads first: nothing is encoded on failure.
        if let Err(error) = self
            .mesh
            .prepare(
                &self.gpu,
                layouts,
                &mut state.mesh,
                MeshPreparation {
                    meshes: frame.meshes,
                    camera: view.camera_position(),
                    reset_history: view.reset_history,
                    indirect: indirect.map(|s| s.as_ref()),
                    ambient: view.ambient,
                    visibility,
                    cull: resolved.is_enabled(names::HIZ_VISIBILITY),
                    clip_from_world: view.jittered_clip_from_world(),
                    render_size: view.render_size,
                    surface: ssr.is_some(),
                },
            )
            .context("preparing scene meshes")
        {
            abort_scene(state, &mut self.registry, view.id);
            return Err(error);
        }
        state.hiz_active = false;
        state.hiz_depth_ready = false;
        state.hiz_report = VisibilityReport::default();
        if resolved.is_enabled(names::HIZ_VISIBILITY) && visibility.is_some() {
            let count = state.mesh.candidate_count();
            let fallback = if self.hiz.is_none() {
                Some("the device lacks the Hi-Z or indirect draw capabilities".to_owned())
            } else if state.mesh.occluder_count() == 0 {
                Some("no certified occluder was submitted".to_owned())
            } else if count > MAX_INDIRECT_INSTANCES {
                Some(format!(
                    "{count} opaque instances exceed the {MAX_INDIRECT_INSTANCES} query budget"
                ))
            } else if state.mesh.indirect_batch_count() > MAX_INDIRECT_BATCHES {
                Some(format!("more than {MAX_INDIRECT_BATCHES} indirect batches"))
            } else {
                None
            };
            state.hiz_report = VisibilityReport {
                requested: true,
                active: false,
                occluders: state.mesh.occluder_count(),
                candidates: count,
                indirect_batches: state.mesh.indirect_batch_count(),
                fallback,
            };
            if state.hiz_report.fallback.is_none() {
                let reuse = state.hiz_view.as_ref().is_some_and(|v| {
                    v.size() == view.render_size && v.capacity() as usize >= count
                });
                if !reuse {
                    state.hiz_view = None;
                    if let Some((kernel, _)) = &self.hiz {
                        match kernel.create_view(&self.gpu, view.render_size, count as u32) {
                            Ok(created) => state.hiz_view = Some(created),
                            Err(error) => {
                                state.hiz_report.fallback = Some(format!("Hi-Z view: {error:#}"));
                            }
                        }
                    }
                }
                state.hiz_active = state.hiz_view.is_some() && state.hiz_report.fallback.is_none();
            }
        }
        let mut targets = match state.targets.take() {
            Some(t) if t.render_size == view.render_size && t.output_size == view.output_size => t,
            _ => FrameTargets::new(&device, view.render_size, view.output_size),
        };
        if state.hiz_active {
            targets.ensure_occluder_depth(&device);
        }
        if needs.normals {
            targets.ensure_normals(&device);
        }
        if needs.motion {
            targets.ensure_motion(&device);
        }
        if needs.screen_lighting {
            targets.ensure_screen_lighting(&device);
        }
        if ssr.is_some() {
            targets.ensure_surface_material(&device);
        } else {
            // Release the three render-size targets once the view stops using them.
            targets.surface_material = None;
        }
        state.lighting.set_screen(
            &device,
            layouts,
            &self.lighting,
            targets
                .screen_lighting
                .as_ref()
                .filter(|_| needs.screen_lighting),
        );
        let light_count = state
            .lighting
            .prepare(
                &self.gpu,
                layouts,
                &self.lighting,
                &state.uniform,
                &LightingFrame {
                    view,
                    lights: frame.lights,
                    shadows: resolved.is_enabled(names::SHADOWS),
                    clusters: resolved.is_enabled(names::CLUSTERS),
                    atlas: self.atlas,
                },
            )
            .context("preparing lights");
        let light_count = match light_count {
            Ok(count) => count,
            Err(error) => {
                abort_scene(state, &mut self.registry, view.id);
                state.targets = Some(targets);
                return Err(error);
            }
        };
        let current = view.clip_from_world();
        let previous = state.history.previous(current, view.reset_history);
        let uniform = view.uniform(previous, state.history.frame_index(), light_count);
        queue.write_buffer(&state.uniform, 0, bytemuck::bytes_of(&uniform));

        let mut stats = DrawStats::default();
        let composite = view.presentation == Presentation::Enabled;
        let mut io = presentation_io(&device, target, state.composite.take(), composite);
        if composite {
            let base = state.display_base.get_or_insert_with(|| {
                Target::new(
                    &device,
                    "engine UI-free display",
                    target.size,
                    target.format,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                )
            });
            if base.size() != target.size || base.texture.format() != target.format {
                *base = Target::new(
                    &device,
                    "engine UI-free display",
                    target.size,
                    target.format,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                );
            }
            io.output.as_mut().expect("output").view = base.view.clone();
        }
        io.targets = Some(targets);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("engine scene stages"),
        });
        clear_scene(
            &mut encoder,
            io.targets.as_ref().expect("targets set above"),
        );
        let result = (|| -> Result<Option<HostUpscale>> {
            for stage in [
                Stage::Prepare,
                Stage::Shadow,
                Stage::Prepass,
                Stage::OccluderDepth,
                Stage::Visibility,
                Stage::Opaque,
                Stage::Sky,
                Stage::OpaqueEffects,
                Stage::Transparent,
            ] {
                run_stage(
                    StageRun {
                        gpu: &self.gpu,
                        layouts,
                        registry: &mut self.registry,
                        mesh: &self.mesh,
                        hiz: self.hiz.as_ref(),
                        output: &mut self.output,
                        upscale: &self.upscale,
                        ssr_pass: &self.ssr,
                        shadow_alignment: self.shadow_alignment,
                        lighting: &self.lighting,
                        state,
                        view,
                        frame,
                        needs,
                        ssr,
                    },
                    stage,
                    &mut encoder,
                    &mut io,
                    &mut resolved,
                    &mut stats,
                )?;
            }
            let finished = std::mem::replace(
                &mut encoder,
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("engine output stages"),
                }),
            );
            queue.submit([finished.finish()]);
            state.lighting.after_submit();
            let targets = io.targets.as_ref().expect("targets set above");
            let textures = SceneTextures {
                hdr: targets.scene_color(io.scene_index),
                depth: &targets.depth,
                motion: targets.motion.as_ref(),
                reset_history: view.reset_history,
                render_size: view.render_size,
                output_size: view.output_size,
            };
            let decision = host.upscale(&self.gpu, &textures)?;
            Ok(Some(decision))
        })();
        let decision = match result {
            Ok(decision) => decision,
            Err(error) => {
                abort_scene(state, &mut self.registry, view.id);
                state.targets = io.targets.take();
                state.composite = io.composite.take();
                return Err(error);
            }
        };
        if let Some(HostUpscale::Abort) = decision {
            abort_scene(state, &mut self.registry, view.id);
            state.targets = io.targets.take();
            state.composite = io.composite.take();
            let report = ViewReport {
                view: Some(view.id),
                evaluation_id: Some(evaluation_id),
                aborted: true,
                features: resolved,
                lighting: state.lighting.report.clone(),
                ..Default::default()
            };
            state.report = report.clone();
            return Ok(report);
        }
        io.current_hdr = Some(
            io.targets
                .as_ref()
                .expect("targets")
                .scene_color(io.scene_index)
                .view
                .clone(),
        );
        if let Some(HostUpscale::Upscaled(upscaled)) = decision {
            io.current_hdr = Some(upscaled);
            io.source = HdrSource::Host;
            for state in resolved
                .states
                .iter_mut()
                .filter(|s| s.stage == Stage::Upscale && s.enabled)
            {
                state.activity = Activity::ReplacedByHost;
            }
        }
        let result = (|| -> Result<()> {
            let stages: &[Stage] = if io.source == HdrSource::Host {
                &[Stage::PostProcess, Stage::Tonemap]
            } else {
                &[Stage::Upscale, Stage::PostProcess, Stage::Tonemap]
            };
            for &stage in stages {
                run_stage(
                    StageRun {
                        gpu: &self.gpu,
                        layouts,
                        registry: &mut self.registry,
                        mesh: &self.mesh,
                        hiz: self.hiz.as_ref(),
                        output: &mut self.output,
                        upscale: &self.upscale,
                        ssr_pass: &self.ssr,
                        shadow_alignment: self.shadow_alignment,
                        lighting: &self.lighting,
                        state,
                        view,
                        frame,
                        needs,
                        ssr,
                    },
                    stage,
                    &mut encoder,
                    &mut io,
                    &mut resolved,
                    &mut stats,
                )?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            abort_scene(state, &mut self.registry, view.id);
            state.targets = io.targets.take();
            state.composite = io.composite.take();
            return Err(error);
        }
        queue.submit([encoder.finish()]);
        state.history.commit(current);
        state.mesh.commit_scene();
        state.committed_evaluation_id = Some(evaluation_id);
        state.committed_view = Some(view.clone());
        state.scene_readable = true;
        state.reset_next = false;
        state.report = ViewReport {
            view: Some(view.id),
            evaluation_id: Some(evaluation_id),
            draws: state.mesh.draws,
            draw_calls: stats.draw_calls,
            instances: stats.instances,
            features: resolved.clone(),
            lighting: state.lighting.report.clone(),
            aborted: false,
            visibility: state.hiz_report.clone(),
        };
        let mut scene_report = state.report.clone();
        for feature in &mut scene_report.features.states {
            if !matches!(feature.stage, Stage::Overlay | Stage::Composite)
                && feature.activity == Activity::Pending
            {
                feature.activity = Activity::Ran;
            }
        }
        state.committed_report = Some(scene_report);
        for feature in &resolved.states {
            if feature.runs()
                && !matches!(feature.stage, Stage::Overlay | Stage::Composite)
                && let FeatureBody::Owned(owned) = &mut self.registry.features[feature.index].body
            {
                owned.finish_scene(view.id, evaluation_id);
            }
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("engine late presentation"),
        });
        let presentation_result = (|| -> Result<()> {
            if view.presentation == Presentation::Enabled {
                let base = state
                    .display_base
                    .as_ref()
                    .context("no retained display source")?;
                let composite = io.composite.as_ref().context("no presentation targets")?;
                self.composite_copy.encode_with(
                    &device,
                    &queue,
                    &mut encoder,
                    OutputJob {
                        hdr: &base.view,
                        target: &composite.colors[0].view,
                        format: target.format,
                        viewport: Viewport::full(target.size),
                        linear: view.linear_output,
                    },
                )?;
                io.output.as_mut().context("no output")?.view = composite.colors[0].view.clone();
                io.composite_index = 0;
                for stage in [Stage::Overlay, Stage::Composite] {
                    run_presentation(
                        stage,
                        &self.gpu,
                        layouts,
                        &mut self.registry,
                        state.lighting.bind_group(),
                        view,
                        frame.world,
                        &mut encoder,
                        &mut io,
                        &mut resolved,
                        &mut stats,
                        host,
                    )?;
                }
                finish_presentation(
                    &mut self.composite_copy,
                    &self.gpu,
                    &mut encoder,
                    &io,
                    view.linear_output,
                )?;
            } else {
                for feature in resolved
                    .states
                    .iter_mut()
                    .filter(|f| matches!(f.stage, Stage::Overlay | Stage::Composite) && f.enabled)
                {
                    feature.activity = Activity::Idle;
                }
            }
            Ok(())
        })();
        if presentation_result.is_ok() {
            queue.submit([encoder.finish()]);
        }
        let targets = io.targets.take().expect("targets set above");
        state.final_hdr = match io.source {
            HdrSource::Scene => Some(targets.scene_color(io.scene_index).texture.clone()),
            HdrSource::Upscaled => targets.upscaled.as_ref().map(|t| t.texture.clone()),
            HdrSource::Post(i) => targets.post[i].as_ref().map(|t| t.texture.clone()),
            HdrSource::Host => None,
        };
        state.targets = Some(targets);
        state.scene_index = io.scene_index;
        state.composite = io.composite.take();
        presentation_result?;
        for feature in &mut resolved.states {
            if feature.activity == Activity::Pending {
                feature.activity = Activity::Ran;
            }
        }
        let report = ViewReport {
            view: Some(view.id),
            evaluation_id: Some(evaluation_id),
            draws: state.mesh.draws,
            draw_calls: stats.draw_calls,
            instances: stats.instances,
            features: resolved,
            lighting: state.lighting.report.clone(),
            aborted: false,
            visibility: state.hiz_report.clone(),
        };
        state.report = report.clone();
        Ok(report)
    }

    /// Retry only the late presentation of the last committed scene.
    /// Scene features, camera/model history, and host upscale are untouched.
    pub fn retry_view_presentation(
        &mut self,
        view_id: ViewId,
        target: &OutputTarget,
        world: Option<&World>,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        let state = self
            .views
            .get_mut(&view_id)
            .context("no committed scene for view")?;
        let view = state
            .committed_view
            .as_ref()
            .context("no committed scene for view")?;
        ensure!(
            view.presentation == Presentation::Enabled,
            "scene has no late presentation"
        );
        let base = state
            .display_base
            .as_ref()
            .context("no retained display source")?;
        ensure!(
            base.size() == target.size && base.texture.format() == target.format,
            "retry target size/format differs from committed scene"
        );
        let mut resolved = self.registry.resolve(&view.features);
        for feature in resolved
            .states
            .iter_mut()
            .filter(|f| !matches!(f.stage, Stage::Overlay | Stage::Composite) && f.enabled)
        {
            feature.activity = Activity::Idle;
        }
        let mut io = presentation_io(&self.gpu.device, target, state.composite.take(), true);
        let mut stats = DrawStats::default();
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("engine retry presentation"),
            });
        let result = (|| -> Result<()> {
            let composite = io.composite.as_ref().context("no presentation targets")?;
            self.composite_copy.encode_with(
                &self.gpu.device,
                &self.gpu.queue,
                &mut encoder,
                OutputJob {
                    hdr: &base.view,
                    target: &composite.colors[0].view,
                    format: target.format,
                    viewport: Viewport::full(target.size),
                    linear: view.linear_output,
                },
            )?;
            for stage in [Stage::Overlay, Stage::Composite] {
                run_presentation(
                    stage,
                    &self.gpu,
                    &self.layouts,
                    &mut self.registry,
                    state.lighting.bind_group(),
                    view,
                    world,
                    &mut encoder,
                    &mut io,
                    &mut resolved,
                    &mut stats,
                    host,
                )?;
            }
            finish_presentation(
                &mut self.composite_copy,
                &self.gpu,
                &mut encoder,
                &io,
                view.linear_output,
            )
        })();
        if result.is_ok() {
            self.gpu.queue.submit([encoder.finish()]);
        }
        state.composite = io.composite.take();
        result?;
        for feature in &mut resolved.states {
            if feature.activity == Activity::Pending {
                feature.activity = Activity::Ran;
            }
        }
        let mut report = state
            .committed_report
            .clone()
            .context("no committed scene report")?;
        for retry_state in resolved
            .states
            .into_iter()
            .filter(|feature| matches!(feature.stage, Stage::Overlay | Stage::Composite))
        {
            if let Some(state) = report
                .features
                .states
                .iter_mut()
                .find(|state| state.name == retry_state.name)
            {
                *state = retry_state;
            }
        }
        report.draw_calls += stats.draw_calls;
        report.instances += stats.instances;
        state.report = report.clone();
        Ok(report)
    }

    /// Run overlays and final display filters without a 3D scene.
    pub fn render_overlay_only(
        &mut self,
        target: &OutputTarget,
        world: Option<&World>,
        overrides: &crate::FeatureOverrides,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        self.render_presentation(None, target, world, overrides, host, false)
    }

    /// [`Self::render_overlay_only`] into a display-linear HDR image: the
    /// presentation copies keep values above 1.0 (see
    /// `ViewData::linear_output`).
    pub fn render_overlay_only_linear(
        &mut self,
        target: &OutputTarget,
        world: Option<&World>,
        overrides: &crate::FeatureOverrides,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        self.render_presentation(None, target, world, overrides, host, true)
    }

    /// Composite overlays and final filters over an already tonemapped,
    /// UI-free image. Source and target have equal size. The source may alias
    /// the target: it is sampled into an owned scratch image before any writes
    /// to the caller's target. Scene temporal histories are not advanced.
    pub fn render_overlay_over(
        &mut self,
        source: PresentationInput<'_>,
        target: &OutputTarget,
        world: Option<&World>,
        overrides: &crate::FeatureOverrides,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        ensure!(
            source.size == target.size,
            "presentation source and target sizes must match"
        );
        self.render_presentation(Some(source), target, world, overrides, host, false)
    }

    fn render_presentation(
        &mut self,
        source: Option<PresentationInput<'_>>,
        target: &OutputTarget,
        world: Option<&World>,
        overrides: &crate::FeatureOverrides,
        host: &mut dyn HostStages,
        linear: bool,
    ) -> Result<ViewReport> {
        ensure!(
            target.size[0] > 0 && target.size[1] > 0,
            "presentation target must be nonzero"
        );
        let size = target.size;
        let mut view = ViewData::new(
            OVERLAY_ONLY,
            glam::Mat4::IDENTITY,
            glam::Mat4::IDENTITY,
            size,
            size,
        )?;
        view.features = overrides.clone();
        let device = self.gpu.device.clone();
        let gpu = &self.gpu;
        let layouts = &self.layouts;
        let state = self
            .views
            .entry(OVERLAY_ONLY)
            .or_insert_with(|| ViewState::new(gpu, layouts, &self.lighting));
        let uniform = view.uniform(view.clip_from_world(), 0, 0);
        gpu.queue
            .write_buffer(&state.uniform, 0, bytemuck::bytes_of(&uniform));
        let mut resolved = self.registry.resolve(&view.features);
        for feature in resolved
            .states
            .iter_mut()
            .filter(|f| !matches!(f.stage, Stage::Overlay | Stage::Composite) && f.enabled)
        {
            feature.activity = Activity::Idle;
        }
        let needs_composite =
            source.is_some() || composite_needed(&self.registry, &resolved, &view);
        let mut io = presentation_io(&device, target, state.composite.take(), needs_composite);
        let mut stats = DrawStats::default();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("engine late presentation"),
        });
        let result = (|| -> Result<()> {
            if let Some(source) = source {
                let output = io.output.as_ref().context("no presentation output")?;
                self.composite_copy.encode_with(
                    &device,
                    &gpu.queue,
                    &mut encoder,
                    OutputJob {
                        hdr: source.view,
                        target: &output.view,
                        format: output.format,
                        viewport: Viewport::full(size),
                        linear,
                    },
                )?;
            } else if io.final_output.is_some() {
                let output = io.output.as_ref().context("no presentation output")?;
                let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("engine clear presentation"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &output.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
            }
            for stage in [Stage::Overlay, Stage::Composite] {
                run_presentation(
                    stage,
                    gpu,
                    layouts,
                    &mut self.registry,
                    state.lighting.bind_group(),
                    &view,
                    world,
                    &mut encoder,
                    &mut io,
                    &mut resolved,
                    &mut stats,
                    host,
                )?;
            }
            finish_presentation(&mut self.composite_copy, gpu, &mut encoder, &io, linear)
        })();
        gpu.queue.submit([encoder.finish()]);
        state.composite = io.composite.take();
        result?;
        for feature in &mut resolved.states {
            if feature.activity == Activity::Pending {
                feature.activity = Activity::Ran;
            }
        }
        let report = ViewReport {
            view: None,
            draw_calls: stats.draw_calls,
            instances: stats.instances,
            features: resolved,
            ..Default::default()
        };
        state.report = report.clone();
        Ok(report)
    }

    /// Pin presentation data before producing a UI-free scene or generated
    /// frames. Only effective enabled participants acquire snapshots, in their
    /// execution order. The host must end the sequence on every Result path.
    pub fn begin_presentation_sequence(
        &mut self,
        overrides: &crate::FeatureOverrides,
    ) -> Result<()> {
        ensure!(
            !self.presentation_sequence,
            "presentation sequence already active"
        );
        let resolved = self.registry.resolve(overrides);
        self.presentation_sequence = true;
        self.presentation_sequence_features.clear();
        let result = (|| {
            for state in resolved.states.iter().filter(|state| state.runs()) {
                let index = state.index;
                let entry = &mut self.registry.features[index];
                if matches!(entry.descriptor.stage, Stage::Overlay | Stage::Composite)
                    && let FeatureBody::Owned(feature) = &mut entry.body
                {
                    // Include the attempted feature so an error can release its
                    // partially acquired snapshot; never end an unstarted one.
                    self.presentation_sequence_features.push(index);
                    feature.begin_presentation_sequence()?;
                }
            }
            Ok(())
        })();
        if result.is_err() {
            self.end_presentation_sequence();
        }
        result
    }

    pub fn end_presentation_sequence(&mut self) {
        if !self.presentation_sequence {
            return;
        }
        for index in std::mem::take(&mut self.presentation_sequence_features)
            .into_iter()
            .rev()
        {
            if let FeatureBody::Owned(feature) = &mut self.registry.features[index].body {
                feature.end_presentation_sequence();
            }
        }
        self.presentation_sequence = false;
    }

    /// Share a snapshot across all outputs, or join the host's existing
    /// sequence. Releases a locally created sequence on success and error.
    /// `body` may fail with any error type that a pipeline [`Error`] converts into.
    pub fn with_presentation_sequence<T, E: From<Error>>(
        &mut self,
        overrides: &crate::FeatureOverrides,
        body: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        if self.presentation_sequence {
            return body(self);
        }
        self.begin_presentation_sequence(overrides)?;
        let result = body(self);
        self.end_presentation_sequence();
        result
    }

    /// Names of running presentation extensions that have not opted into
    /// replay on generated frames. Disabled features do not block generation.
    pub fn presentation_blockers(&self, overrides: &crate::FeatureOverrides) -> Vec<String> {
        self.registry.presentation_blockers(overrides)
    }

    /// Read back the final HDR colour (after post-processing, output size)
    /// of `view`'s last frame as linear RGBA `f32`, top row first.
    pub fn read_hdr(&self, view: ViewId) -> Result<HdrImage> {
        let state = self
            .views
            .get(&view)
            .context("no frame was rendered for this view")?;
        let texture = state
            .final_hdr
            .as_ref()
            .context("the final HDR colour of this view is host-owned (upscaled by the host)")?;
        crate::readback::read_rgba16f(&self.gpu, texture)
    }

    /// The auto-exposure state of `view`'s last frame: the adapted and the
    /// target exposure value (log2 of the exposure scale) and the scale.
    /// `None` when the view never ran auto-exposure. Blocks on the GPU.
    pub fn auto_exposure(&self, view: ViewId) -> Result<Option<AutoExposureState>> {
        let Some(buffer) = self
            .post
            .readbacks
            .lock()
            .expect("post readbacks lock")
            .get(&view)
            .cloned()
        else {
            return Ok(None);
        };
        let slice = buffer.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.gpu.wait_idle().map_err(Error::external)?;
        receiver
            .recv()
            .context("auto exposure readback was not mapped")?
            .context("mapping the auto exposure readback")?;
        let values: [f32; 4] = {
            let mapped = slice.get_mapped_range().map_err(|error| Error::Readback {
                what: "auto exposure",
                error,
            })?;
            bytemuck::pod_read_unaligned(&mapped[..16])
        };
        buffer.unmap();
        Ok((values[3] > 0.5).then_some(AutoExposureState {
            scale: values[0],
            ev: values[1],
            target_ev: values[2],
        }))
    }

    /// Read back the motion vectors (`xy`, render pixels) of `view`'s last
    /// frame; an error when no feature or host needed motion.
    pub fn read_motion(&self, view: ViewId) -> Result<HdrImage> {
        let targets = self
            .targets(view)
            .context("no frame was rendered for this view")?;
        let motion = targets
            .motion
            .as_ref()
            .context("this view produced no motion vectors")?;
        crate::readback::read_rgba16f(&self.gpu, &motion.texture)
    }

    /// Read back the world normals of `view`'s last frame; an error when no
    /// running feature needed normals.
    pub fn read_normals(&self, view: ViewId) -> Result<HdrImage> {
        let targets = self
            .targets(view)
            .context("no frame was rendered for this view")?;
        let normals = targets
            .normals
            .as_ref()
            .context("this view produced no normals")?;
        crate::readback::read_rgba16f(&self.gpu, &normals.texture)
    }

    /// Read back the surface material of `view`'s last frame as
    /// `[normal_roughness, f0_coverage, fallback_specular]`; an error when
    /// `engine.ssr` did not run in that frame.
    pub fn read_surface_material(&self, view: ViewId) -> Result<[HdrImage; 3]> {
        let targets = self
            .targets(view)
            .context("no frame was rendered for this view")?;
        let surface = targets
            .surface_material
            .as_ref()
            .context("this view produced no surface material")?;
        let [normal, f0, fallback] = surface.targets();
        let read = |target: &Target| crate::readback::read_rgba16f(&self.gpu, &target.texture);
        Ok([read(normal)?, read(f0)?, read(fallback)?])
    }

    /// Read back render-size scene HDR colour (before upscale/post).
    pub fn read_scene_hdr(&self, view: ViewId) -> Result<HdrImage> {
        let state = self
            .views
            .get(&view)
            .context("no frame was rendered for this view")?;
        ensure!(
            state.scene_readable,
            "the last scene attempt did not commit readable colour"
        );
        let targets = state
            .targets
            .as_ref()
            .context("no frame was rendered for this view")?;
        let index = state.scene_index;
        crate::readback::read_rgba16f(&self.gpu, &targets.scene_color(index).texture)
    }
}

/// Auto-exposure of one view: `scale = 2^ev`, adapted toward `target_ev`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoExposureState {
    pub scale: f32,
    pub ev: f32,
    pub target_ev: f32,
}

/// Linear RGBA `f32` pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct HdrImage {
    pub size: [u32; 2],
    pub pixels: Vec<[f32; 4]>,
}

impl HdrImage {
    pub fn pixel(&self, x: u32, y: u32) -> [f32; 4] {
        self.pixels[(y * self.size[0] + x) as usize]
    }
}

fn clear_scene(encoder: &mut wgpu::CommandEncoder, targets: &FrameTargets) {
    fn clear(
        view: &wgpu::TextureView,
        color: wgpu::Color,
    ) -> Option<wgpu::RenderPassColorAttachment<'_>> {
        Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(color),
                store: wgpu::StoreOp::Store,
            },
        })
    }
    let mut colors = vec![clear(&targets.hdr.view, wgpu::Color::BLACK)];
    if let Some(normals) = &targets.normals {
        colors.push(clear(&normals.view, wgpu::Color::TRANSPARENT));
    }
    if let Some(motion) = &targets.motion {
        colors.push(clear(&motion.view, wgpu::Color::TRANSPARENT));
    }
    if let Some(screen) = &targets.screen_lighting {
        // Two passes: four Rgba16Float attachments alone reach the 32-byte
        // per-sample colour attachment limit.
        let [shadow, ao, indirect, reflection] = screen.targets();
        let color = |v: [f32; 4]| wgpu::Color {
            r: f64::from(v[0]),
            g: f64::from(v[1]),
            b: f64::from(v[2]),
            a: f64::from(v[3]),
        };
        let d = crate::targets::SCREEN_LIGHTING_DEFAULTS;
        for pair in [
            [(shadow, d[0]), (ao, d[1])],
            [(indirect, d[2]), (reflection, d[3])],
        ] {
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("engine clear screen lighting"),
                color_attachments: &[
                    clear(&pair[0].0.view, color(pair[0].1)),
                    clear(&pair[1].0.view, color(pair[1].1)),
                ],
                ..Default::default()
            });
        }
    }
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("engine clear"),
        color_attachments: &colors,
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &targets.depth.view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    });
}

struct StageRun<'a, 'f> {
    gpu: &'a GpuContext,
    layouts: &'a PipelineLayouts,
    registry: &'a mut FeatureRegistry,
    mesh: &'a MeshRenderer,
    hiz: Option<&'a (HiZKernel, HiZIndirect)>,
    output: &'a mut OutputPass,
    upscale: &'a UpscalePass,
    ssr_pass: &'a SsrPass,
    shadow_alignment: u32,
    lighting: &'a LightingRenderer,
    state: &'a mut ViewState,
    view: &'a ViewData,
    frame: &'a SceneFrame<'f>,
    needs: crate::feature::FeatureNeeds,
    /// Screen-space reflection settings while `engine.ssr` is active in the view.
    ssr: Option<SsrSettings>,
}

fn run_stage(
    mut run: StageRun<'_, '_>,
    stage: Stage,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
    resolved: &mut ResolvedFeatures,
    stats: &mut DrawStats,
) -> Result<()> {
    if stage == Stage::Shadow {
        run.state.lighting.clear_shadows(encoder);
    }
    let order: Vec<usize> = run.registry.ordered().to_vec();
    for index in order {
        let registered = &run.registry.features[index];
        if registered.descriptor.stage != stage {
            continue;
        }
        let name = registered.descriptor.name.clone();
        if !resolved.is_enabled(&name) {
            continue;
        }
        let builtin = matches!(registered.body, FeatureBody::Builtin);
        if builtin {
            let ran = run_builtin(&mut run, &name, encoder, io, stats)
                .with_context(|| format!("render feature {name}"))?;
            if !ran {
                resolved.set_activity(&name, Activity::Idle);
            }
            continue;
        }
        let registered = &mut run.registry.features[index];
        match &mut registered.body {
            FeatureBody::Builtin | FeatureBody::Host | FeatureBody::Descriptor => {}
            FeatureBody::Owned(feature) => {
                ensure!(
                    registered.prepared,
                    "render feature {name} was not prepared"
                );
                let mut context = FeatureContext {
                    gpu: run.gpu,
                    encoder,
                    stage,
                    view: run.view,
                    view_bind_group: if stage == Stage::Shadow {
                        run.state.lighting.shadow_group()
                    } else {
                        run.state.lighting.bind_group()
                    },
                    layouts: run.layouts,
                    world: run.frame.world,
                    shadows: Some(&run.state.lighting),
                    io,
                    stats,
                    name: &name,
                };
                feature
                    .encode(&mut context)
                    .with_context(|| format!("render feature {name}"))?;
            }
        }
    }
    Ok(())
}

fn reset_feature_histories(registry: &mut FeatureRegistry, view: ViewId) {
    for entry in &mut registry.features {
        if let FeatureBody::Owned(feature) = &mut entry.body {
            feature.reset_history(view);
        }
    }
}

fn abort_scene(state: &mut ViewState, registry: &mut FeatureRegistry, view: ViewId) {
    state.mesh.abort_scene();
    state.reset_next = true;
    reset_feature_histories(registry, view);
}

/// Draw only certified current-frame occluders into the isolated depth target.
fn run_hiz_depth(
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
) -> Result<bool> {
    if !run.state.hiz_active {
        return Ok(false);
    }
    let targets = io.targets.as_mut().context("no scene targets")?;
    let depth = targets.ensure_occluder_depth(&run.gpu.device);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(names::HIZ_DEPTH),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &depth.view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    });
    run.mesh
        .draw_occluder_depth(&mut pass, run.state.lighting.bind_group(), &run.state.mesh);
    drop(pass);
    run.state.hiz_depth_ready = true;
    Ok(true)
}

/// Query the pyramid of the isolated depth and compact the opaque instances.
/// Any failure leaves the unchanged direct opaque path and says why.
fn run_hiz_visibility(
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
) -> Result<bool> {
    if !run.state.hiz_active {
        return Ok(false);
    }
    let outcome = (|| -> Result<()> {
        ensure!(
            run.state.hiz_depth_ready,
            "engine.hiz.depth is disabled, so no certified depth exists"
        );
        let (kernel, adapter) = run.hiz.context("Hi-Z capabilities unavailable")?;
        let view = run.state.hiz_view.as_ref().context("Hi-Z view missing")?;
        let targets = io.targets.as_ref().context("no scene targets")?;
        let depth = targets
            .occluder_depth
            .as_ref()
            .context("occluder depth missing")?;
        let size = view.size();
        let masks = kernel
            .encode(
                run.gpu,
                encoder,
                view,
                &depth.texture,
                [0, 0, size[0], size[1]],
                run.state.mesh.queries(),
            )
            .map_err(Error::external)?;
        run.mesh.encode_visibility(
            run.gpu,
            encoder,
            adapter,
            &masks,
            &mut run.state.mesh,
            run.layouts,
        )
    })();
    match outcome {
        Ok(()) => {
            run.state.hiz_report.active = true;
            Ok(true)
        }
        Err(error) => {
            run.state.hiz_active = false;
            run.state.hiz_report.fallback = Some(format!("{error:#}"));
            Ok(false)
        }
    }
}

/// Describe the visible built-in lit surfaces for screen-space reflections:
/// after every opaque writer, depth-tested against the final scene depth.
fn run_surface_material(
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
    stats: &mut DrawStats,
) -> Result<bool> {
    if run.ssr.is_none() {
        return Ok(false);
    }
    let targets = io.targets.as_ref().context("no scene targets")?;
    let surface = targets
        .surface_material
        .as_ref()
        .context("surface-material targets")?;
    fn clear(target: &Target) -> Option<wgpu::RenderPassColorAttachment<'_>> {
        Some(wgpu::RenderPassColorAttachment {
            view: &target.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })
    }
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(names::SURFACE_MATERIAL),
        color_attachments: &[
            clear(&surface.normal_roughness),
            clear(&surface.f0_coverage),
            clear(&surface.fallback_specular),
        ],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &targets.depth.view,
            // Read-only: the scene depth is only tested against.
            depth_ops: None,
            stencil_ops: None,
        }),
        ..Default::default()
    });
    *stats += run.mesh.draw_surface_material(
        &mut pass,
        run.state.lighting.bind_group(),
        &run.state.mesh,
    )?;
    Ok(true)
}

/// Trace and composite screen-space reflections into a distinct scene colour.
fn run_ssr(
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
) -> Result<bool> {
    let Some(settings) = run.ssr else {
        return Ok(false);
    };
    let device = &run.gpu.device;
    let (source, destination) = io.swap_scene(device)?;
    let targets = io.targets.as_ref().context("no scene targets")?;
    let surface = targets
        .surface_material
        .as_ref()
        .context("surface-material targets")?;
    run.ssr_pass.encode(
        device,
        &run.gpu.queue,
        encoder,
        SsrJob {
            view: run.view,
            settings: &settings,
            source: &source,
            depth: &targets.depth.view,
            surface,
            destination: &destination,
        },
    );
    Ok(true)
}

/// Built-in work; `Ok(false)` when there was nothing to do.
fn run_builtin(
    run: &mut StageRun<'_, '_>,
    name: &str,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
    stats: &mut DrawStats,
) -> Result<bool> {
    match name {
        names::HIZ_DEPTH => return run_hiz_depth(run, encoder, io),
        names::HIZ_VISIBILITY => return run_hiz_visibility(run, encoder, io),
        names::SURFACE_MATERIAL => return run_surface_material(run, encoder, io, stats),
        names::SSR => return run_ssr(run, encoder, io),
        _ => {}
    }
    if name == names::CLUSTERS {
        if !run.state.lighting.dispatch {
            return Ok(false);
        }
        run.lighting
            .encode_clusters(encoder, &mut run.state.lighting);
        return Ok(true);
    }
    let state = &*run.state;
    let view_group = state.lighting.bind_group();
    let device = &run.gpu.device;
    let scene_index = io.scene_index;
    let targets = io.targets.as_mut().context("no scene targets")?;
    let scene_pass = |encoder: &'_ mut wgpu::CommandEncoder, targets: &FrameTargets, label| {
        encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.scene_color(scene_index).view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            })
            .forget_lifetime()
    };
    match name {
        names::SHADOWS => {
            let draws = &state.lighting.draws;
            if draws.is_empty() {
                return Ok(false);
            }
            let atlas = state.lighting.atlas();
            for (layer, target) in atlas.layer_views.iter().enumerate() {
                if !draws.iter().any(|d| d.layer == layer as u32) {
                    continue;
                }
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("engine shadow atlas page"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: target,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                for draw in draws.iter().filter(|d| d.layer == layer as u32) {
                    let size = draw.size as f32;
                    pass.set_viewport(draw.x as f32, draw.y as f32, size, size, 0.0, 1.0);
                    pass.set_scissor_rect(draw.x, draw.y, draw.size, draw.size);
                    *stats += run.mesh.draw_shadow(
                        &mut pass,
                        state.lighting.shadow_group(),
                        &state.mesh,
                        draw.index,
                        run.shadow_alignment,
                    );
                }
            }
            Ok(true)
        }
        names::NORMALS | names::MOTION => {
            let normals = name == names::NORMALS;
            if (normals && !run.needs.normals) || (!normals && !run.needs.motion) {
                return Ok(false);
            }
            let (color, depth, depth_load) = if normals {
                let target = targets.normals.as_ref().context("normals target")?;
                (&target.view, &targets.depth.view, wgpu::LoadOp::Load)
            } else {
                let target = targets.motion.as_ref().context("motion target")?;
                let depth = targets.motion_depth.as_ref().context("motion depth")?;
                (&target.view, &depth.view, wgpu::LoadOp::Clear(1.0))
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(name),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: depth_load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            *stats += run
                .mesh
                .draw_prepass(&mut pass, view_group, &state.mesh, normals);
            Ok(true)
        }
        names::OPAQUE => {
            let mut pass = scene_pass(encoder, targets, "engine opaque");
            *stats += run.mesh.draw_opaque(&mut pass, view_group, &state.mesh)?;
            Ok(true)
        }
        names::TRANSPARENT => {
            let mut pass = scene_pass(encoder, targets, "engine transparent");
            *stats += run
                .mesh
                .draw_transparent(&mut pass, view_group, &state.mesh);
            Ok(true)
        }
        names::UPSCALE => {
            if targets.render_size == targets.output_size {
                io.current_hdr = Some(targets.scene_color(io.scene_index).view.clone());
                io.source = HdrSource::Scene;
                return Ok(false);
            }
            let source = targets.scene_color(io.scene_index).view.clone();
            let destination = targets.ensure_upscaled(device).view.clone();
            run.upscale.encode(
                device,
                &run.gpu.queue,
                encoder,
                &source,
                &destination,
                run.view.output_size,
            );
            io.current_hdr = Some(destination);
            io.source = HdrSource::Upscaled;
            Ok(true)
        }
        names::OUTPUT => {
            let hdr = io.current_hdr.clone().context("no HDR colour to output")?;
            let target = io.output.as_ref().context("no output target")?;
            run.output.encode_with(
                device,
                &run.gpu.queue,
                encoder,
                OutputJob {
                    hdr: &hdr,
                    target: &target.view,
                    format: target.format,
                    viewport: target.viewport,
                    linear: run.view.linear_output,
                },
            )?;
            Ok(true)
        }
        other => bail!("unknown built-in feature {other}"),
    }
}

fn composite_needed(
    registry: &FeatureRegistry,
    resolved: &ResolvedFeatures,
    view: &ViewData,
) -> bool {
    registry.features.iter().any(|entry| {
        entry.descriptor.stage == Stage::Composite
            && resolved.is_enabled(&entry.descriptor.name)
            && match &entry.body {
                FeatureBody::Owned(feature) => feature.composite_active(view),
                _ => false,
            }
    })
}

fn presentation_io(
    device: &wgpu::Device,
    target: &OutputTarget,
    cached: Option<CompositeTargets>,
    active: bool,
) -> FrameIo {
    let mut io = FrameIo {
        output: Some(target.clone()),
        composite: cached,
        ..Default::default()
    };
    if active {
        let targets = match io.composite.take() {
            Some(targets) if targets.size == target.size && targets.format == target.format => {
                targets
            }
            _ => CompositeTargets::new(device, target.size, target.format),
        };
        io.output.as_mut().expect("set above").view = targets.colors[0].view.clone();
        io.final_output = Some(target.clone());
        io.composite = Some(targets);
    }
    io
}

fn finish_presentation(
    copy: &mut OutputPass,
    gpu: &GpuContext,
    encoder: &mut wgpu::CommandEncoder,
    io: &FrameIo,
    linear: bool,
) -> Result<()> {
    if let Some(target) = &io.final_output {
        let source = &io.output.as_ref().context("no composite source")?.view;
        copy.encode_with(
            &gpu.device,
            &gpu.queue,
            encoder,
            OutputJob {
                hdr: source,
                target: &target.view,
                format: target.format,
                viewport: Viewport::full(target.size),
                linear,
            },
        )?;
    }
    Ok(())
}
