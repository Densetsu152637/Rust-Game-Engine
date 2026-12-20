//! The 3D frame: per-view state, stage execution and host hooks.

use crate::builtin::mesh::{MeshRenderer, MeshViewState, SceneMesh};
use crate::builtin::passes::{OutputJob, OutputPass, UpscalePass};
use crate::builtin::ssr::SsrPass;
use crate::context::{FeatureSetup, FrameIo, OutputTarget, PipelineLayouts, PresentationInput};
use crate::error::{BoxResult, Context, Error, Result, bail, ensure};
use crate::feature::{
    Activity, FeatureBody, FeatureDescriptor, FeatureRegistry, PipelineFeature, ResolvedFeatures,
    Stage,
};
use crate::instancing::DrawStats;
use crate::lighting::{LightingRenderer, LightingReport, ViewLighting};
use crate::lights::LightList;
use crate::overlay::run_presentation;
use crate::particles::{
    ParticleEmitter, ParticleReadback, ParticleReport, ParticleTick, ParticleTickReport,
    ParticleViewReport,
};
use crate::shader::ShaderComposer;
use crate::shadows::ShadowAtlasConfig;
use crate::targets::{CompositeTargets, FrameTargets, Target};
use crate::view::{Presentation, VIEW_UNIFORM_BYTES, ViewData, ViewHistory, ViewId, Viewport};
use crate::visibility::{HiZIndirect, VisibilityReport};
use bevy_ecs::world::World;
use engine_render_hiz::{HiZKernel, HiZView};
use engine_render_wgpu::GpuContext;
use std::collections::HashMap;

mod view;
mod view_stages;
mod view_targets;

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

/// One presentation without a 3D scene: overlays and final filters into
/// `target`, optionally over an already tonemapped `source`.
struct OverlayPresentation<'a> {
    source: Option<PresentationInput<'a>>,
    target: &'a OutputTarget,
    world: Option<&'a World>,
    overrides: &'a crate::FeatureOverrides,
    /// Keep display-linear values above 1.0 in the presentation copies.
    linear: bool,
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
        self.render_presentation(
            OverlayPresentation {
                source: None,
                target,
                world,
                overrides,
                linear: false,
            },
            host,
        )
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
        self.render_presentation(
            OverlayPresentation {
                source: None,
                target,
                world,
                overrides,
                linear: true,
            },
            host,
        )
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
        self.render_presentation(
            OverlayPresentation {
                source: Some(source),
                target,
                world,
                overrides,
                linear: false,
            },
            host,
        )
    }

    fn render_presentation(
        &mut self,
        request: OverlayPresentation<'_>,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        let OverlayPresentation {
            source,
            target,
            world,
            overrides,
            linear,
        } = request;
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
            begin_presentation(
                &mut self.composite_copy,
                gpu,
                &mut encoder,
                &io,
                source,
                linear,
            )?;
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

/// Seed the presentation output: copy the source scene into it, or clear it
/// when an intermediate output exists without a source.
fn begin_presentation(
    copy: &mut OutputPass,
    gpu: &GpuContext,
    encoder: &mut wgpu::CommandEncoder,
    io: &FrameIo,
    source: Option<PresentationInput<'_>>,
    linear: bool,
) -> Result<()> {
    if let Some(source) = source {
        let output = io.output.as_ref().context("no presentation output")?;
        copy.encode_with(
            &gpu.device,
            &gpu.queue,
            encoder,
            OutputJob {
                hdr: source.view,
                target: &output.view,
                format: output.format,
                viewport: Viewport::full(output.size),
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
    Ok(())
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
