//! The built-in mesh path: material programs, instanced opaque/transparent
//! draws, the shadow, motion and normal passes of engine meshes.

use crate::context::PipelineLayouts;
use crate::error::{Context, Result, ensure};
use crate::indirect::{
    INDIRECT_UNIFORM_BYTES, IndirectScene, LightmapBinding, MAX_INDIRECT_MATERIALS, MaterialArena,
};
use crate::instancing::{DrawStats, Grouping, group_keys};
use crate::resources::{ENGINE_UV2_LAYOUT, ENGINE_VERTEX_LAYOUT, GpuMesh, GpuTexture};
use crate::scoped;
use crate::shader::{
    LIT_WGSL, MOTION_WGSL, NORMALS_WGSL, SHADOW_WGSL, ShaderComposer, compose_mesh_material,
    lit_lightmap_source, lit_surface_source,
};
use crate::targets::{
    DEPTH_FORMAT, HDR_FORMAT, MOTION_FORMAT, NORMALS_FORMAT, SURFACE_MATERIAL_FORMAT,
};
use crate::visibility::project::project_bounds;
use crate::visibility::{
    IndirectOutput, MAX_INSTANCES_PER_BATCH, MAX_OCCLUDER_TRIANGLES, MAX_OCCLUDERS, MeshVisibility,
    VisibilityBatch,
};
use engine_render_hiz::VisibilityQuery;
use engine_render_wgpu::GpuContext;
use glam::Mat4;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Most meshes one view draws per frame.
pub const MAX_SCENE_MESHES: usize = 1 << 20;

/// Material values of the built-in contract (`EngineMaterial` + `maps`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialParams {
    pub tint: [f32; 4],
    pub unlit: bool,
    pub metallic: f32,
    pub roughness: f32,
    pub normal_scale: f32,
    pub receive_shadows: bool,
    pub cast_shadows: bool,
    pub transparent: bool,
}

impl Default for MaterialParams {
    fn default() -> Self {
        Self {
            tint: [1.0; 4],
            unlit: false,
            metallic: 0.0,
            roughness: 0.5,
            normal_scale: 1.0,
            receive_shadows: true,
            cast_shadows: true,
            transparent: false,
        }
    }
}

/// One mesh draw of the built-in path.
#[derive(Clone, Debug)]
pub struct SceneMesh<'a> {
    /// Stable unique id: orders draws and keys motion history.
    pub id: &'a str,
    pub mesh: Arc<GpuMesh>,
    pub world_from_local: Mat4,
    /// Custom material WGSL (the engine material contract); `None` selects
    /// [`LIT_WGSL`].
    pub shader: Option<&'a str>,
    pub params: MaterialParams,
    pub base_color: Option<Arc<GpuTexture>>,
    pub metallic_roughness: Option<Arc<GpuTexture>>,
    pub normal_map: Option<Arc<GpuTexture>>,
    /// Supplied lightmap region sampled by the built-in lit shader. Requires an
    /// indirect scene on the view holding that lightmap, `shader: None` and a
    /// mesh with a second UV set. `None` leaves the draw exactly as before.
    pub lightmap: Option<LightmapBinding>,
}

pub(crate) struct MeshPreparation<'a, 'm> {
    pub meshes: &'a [SceneMesh<'m>],
    pub camera: glam::Vec3,
    pub reset_history: bool,
    pub indirect: Option<&'a IndirectScene>,
    pub ambient: glam::Vec3,
    pub visibility: Option<&'a [MeshVisibility]>,
    /// Build queries, occluders and indirect batches (`engine.hiz.visibility`
    /// is enabled); otherwise the metadata only selects shadow geometry.
    pub cull: bool,
    pub clip_from_world: Mat4,
    pub render_size: [u32; 2],
    /// Build the surface-material pipelines of the built-in lit programs
    /// (`engine.ssr` runs in this view).
    pub surface: bool,
}

/// `EngineInstance` (208 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuInstance {
    pub world_from_local: [[f32; 4]; 4],
    pub normal_from_local: [[f32; 4]; 4],
    pub previous_world_from_local: [[f32; 4]; 4],
    pub params: [u32; 4],
}

struct Program {
    id: u64,
    opaque: wgpu::RenderPipeline,
    transparent: wgpu::RenderPipeline,
    /// Surface-material variant of the built-in lit program, built the first
    /// time a view runs screen-space reflections. Custom shaders never have one.
    surface: Option<wgpu::RenderPipeline>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TextureKey([u64; 7]);

#[derive(PartialEq, Eq, Hash)]
struct MaterialKey {
    program: u64,
    textures: TextureKey,
    values: [u32; 12],
    indirect: Option<Vec<u32>>,
}

struct Batch {
    mesh: Arc<GpuMesh>,
    program: u64,
    lightmapped: bool,
    /// The built-in lit shader (custom shaders have no surface-material output).
    lit: bool,
    material: u32,
    textures: TextureKey,
    instances: std::ops::Range<u32>,
    casts: bool,
    /// Index of the batch's first mesh in the frame's mesh slice.
    source: usize,
}

/// Per-view GPU state of the mesh path.
#[derive(Default)]
pub(crate) struct MeshViewState {
    instances: Option<(wgpu::Buffer, u64, wgpu::BindGroup)>,
    params: Option<(wgpu::Buffer, u64, wgpu::BindGroup)>,
    texture_groups: HashMap<TextureKey, wgpu::BindGroup>,
    previous_models: HashMap<String, Mat4>,
    pending_models: Option<HashMap<String, Mat4>>,
    opaque: Vec<Batch>,
    opaque_instances: Vec<GpuInstance>,
    queries: Vec<VisibilityQuery>,
    visibility_batches: Vec<VisibilityBatch>,
    indirect_ranges: Vec<std::ops::Range<usize>>,
    indirect_output: Option<IndirectOutput>,
    occluders: Vec<(Arc<GpuMesh>, u32)>,
    shadow_base: Option<Vec<(Arc<GpuMesh>, u32)>>,
    transparent: Vec<Batch>,
    pub draws: usize,
    indirect: bool,
}
impl MeshViewState {
    pub(crate) fn queries(&self) -> &[VisibilityQuery] {
        &self.queries
    }
    pub(crate) fn indirect_output(&self) -> Option<&IndirectOutput> {
        self.indirect_output.as_ref()
    }
    pub(crate) fn occluder_count(&self) -> usize {
        self.occluders.len()
    }
    pub(crate) fn candidate_count(&self) -> usize {
        self.opaque_instances.len()
    }
    pub(crate) fn indirect_batch_count(&self) -> usize {
        self.visibility_batches.len()
    }
    pub(crate) fn commit_scene(&mut self) {
        if let Some(models) = self.pending_models.take() {
            self.previous_models = models;
        }
    }

    pub(crate) fn abort_scene(&mut self) {
        self.pending_models = None;
    }
    pub(crate) fn invalidate_material_bindings(&mut self) {
        self.texture_groups.clear();
        self.params = None;
    }
}

/// Shared programs and pipelines of the mesh path.
pub(crate) struct MeshRenderer {
    pipeline_layout: wgpu::PipelineLayout,
    indirect_pipeline_layout: Option<wgpu::PipelineLayout>,
    uniform_alignment: u32,
    black_cube: Option<wgpu::TextureView>,
    black_lightmap: Option<wgpu::TextureView>,
    /// Legacy, native-indirect and lightmapped (native-indirect) programs.
    programs: [HashMap<String, Program>; 3],
    next_program: u64,
    shadow: wgpu::RenderPipeline,
    occluder_depth: wgpu::RenderPipeline,
    diagnostic: wgpu::RenderPipeline,
    shadow_layout: wgpu::BindGroupLayout,
    shadow_index: (wgpu::Buffer, wgpu::BindGroup),
    motion: wgpu::RenderPipeline,
    normals: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    white: Arc<GpuTexture>,
}

fn module(device: &wgpu::Device, label: &str, source: &str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

fn depth_state(write: bool) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(write),
        depth_compare: Some(wgpu::CompareFunction::LessEqual),
        stencil: Default::default(),
        bias: Default::default(),
    }
}

#[allow(clippy::too_many_arguments)]
fn mesh_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    target: Option<(wgpu::TextureFormat, Option<wgpu::BlendState>)>,
    depth_write: bool,
    uv2: bool,
) -> wgpu::RenderPipeline {
    let targets = target.map(|(format, blend)| wgpu::ColorTargetState {
        format,
        blend,
        write_mask: wgpu::ColorWrites::ALL,
    });
    let targets = [targets];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: if uv2 {
                &[Some(ENGINE_VERTEX_LAYOUT), Some(ENGINE_UV2_LAYOUT)]
            } else {
                &[Some(ENGINE_VERTEX_LAYOUT)]
            },
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(depth_state(depth_write)),
        multisample: Default::default(),
        fragment: target.is_some().then(|| wgpu::FragmentState {
            module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// The surface-material variant of a built-in lit program: three colour
/// outputs, depth-tested against (not writing) the final scene depth.
fn surface_material_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    uv2: bool,
) -> wgpu::RenderPipeline {
    let target = Some(wgpu::ColorTargetState {
        format: SURFACE_MATERIAL_FORMAT,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    });
    let targets = [target.clone(), target.clone(), target];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("engine surface material"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: if uv2 {
                &[Some(ENGINE_VERTEX_LAYOUT), Some(ENGINE_UV2_LAYOUT)]
            } else {
                &[Some(ENGINE_VERTEX_LAYOUT)]
            },
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(depth_state(false)),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Compile the surface-material variant of the built-in lit program.
fn surface_program_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    indirect: bool,
    lightmapped: bool,
) -> Result<wgpu::RenderPipeline> {
    let lit = if lightmapped {
        lit_lightmap_source()?
    } else {
        LIT_WGSL.to_owned()
    };
    let composed = compose_mesh_material(&lit_surface_source(&lit)?, indirect)?;
    scoped(device, || {
        let module = module(device, "engine surface material", &composed);
        Ok(surface_material_pipeline(
            device,
            layout,
            &module,
            lightmapped,
        ))
    })
    .context("creating the surface-material pipeline")
}

/// Depth-free flat-colour pipeline replaying compacted camera draws.
fn diagnostic_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("engine hiz diagnostic"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(ENGINE_VERTEX_LAYOUT)],
        },
        primitive: Default::default(),
        // Omitted pixels can only be caused by culling, never by depth.
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                // Colour keeps the last tag; alpha counts covering fragments.
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent::REPLACE,
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl MeshRenderer {
    /// Replay the frame's compacted opaque draws without depth testing.
    pub(crate) fn draw_visibility_diagnostic(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
    ) -> Result<()> {
        let output = state
            .indirect_output
            .as_ref()
            .context("the view has no compacted camera draws")?;
        pass.set_pipeline(&self.diagnostic);
        pass.set_bind_group(0, view, &[]);
        for index in 0..output.batches.len() {
            output.draw_batch(pass, index)?;
        }
        Ok(())
    }

    pub(crate) fn encode_visibility(
        &self,
        gpu: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        adapter: &crate::visibility::HiZIndirect,
        masks: &engine_render_hiz::VisibilityOutput,
        state: &mut MeshViewState,
        layouts: &PipelineLayouts,
    ) -> Result<()> {
        let output = adapter.encode(
            gpu,
            encoder,
            masks,
            &state.opaque_instances,
            &state.visibility_batches,
            &layouts.instances,
        )?;
        state.indirect_output = Some(output);
        Ok(())
    }

    pub(crate) fn draw_occluder_depth(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
    ) -> DrawStats {
        let mut stats = DrawStats::default();
        let Some((_, _, instances)) = &state.instances else {
            return stats;
        };
        pass.set_pipeline(&self.occluder_depth);
        pass.set_bind_group(0, view, &[]);
        pass.set_bind_group(3, instances, &[]);
        for (mesh, index) in &state.occluders {
            mesh.draw(pass, *index..*index + 1);
            stats.draw_calls += 1;
            stats.instances += 1;
        }
        stats
    }
    pub fn new(gpu: &GpuContext, layouts: &PipelineLayouts) -> Result<Self> {
        let device = &gpu.device;
        let composer = ShaderComposer::new();
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("engine material layout"),
            bind_group_layouts: &[
                Some(&layouts.view),
                Some(&layouts.material_textures),
                Some(&layouts.material_params),
                Some(&layouts.instances),
            ],
            immediate_size: 0,
        });
        let indirect_pipeline_layout = layouts.indirect_material.as_ref().map(|indirect| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("engine indirect material layout"),
                bind_group_layouts: &[
                    Some(&layouts.view),
                    Some(&indirect.textures),
                    Some(&indirect.params),
                    Some(&layouts.instances),
                ],
                immediate_size: 0,
            })
        });
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine shadow pass"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(16),
                },
                count: None,
            }],
        });
        let alignment = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(16);
        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("engine shadow indices"),
            size: alignment * crate::lights::MAX_SHADOWS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut indices = vec![0u8; (alignment * crate::lights::MAX_SHADOWS as u64) as usize];
        for i in 0..crate::lights::MAX_SHADOWS {
            let at = i * alignment as usize;
            indices[at..at + 4].copy_from_slice(&(i as u32).to_ne_bytes());
        }
        gpu.queue.write_buffer(&index_buffer, 0, &indices);
        let index_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("engine shadow indices"),
            layout: &shadow_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &index_buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(16),
                }),
            }],
        });
        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("engine shadow layout"),
                bind_group_layouts: &[
                    Some(&layouts.view),
                    Some(&shadow_layout),
                    None,
                    Some(&layouts.instances),
                ],
                immediate_size: 0,
            });
        let prepass_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("engine prepass layout"),
            bind_group_layouts: &[Some(&layouts.view), None, None, Some(&layouts.instances)],
            immediate_size: 0,
        });
        let (shadow, motion, normals, occluder_depth, diagnostic) = scoped(device, || {
            let shadow_module = module(device, "engine shadow", &composer.compose(SHADOW_WGSL)?);
            let motion_module = module(device, "engine motion", &composer.compose(MOTION_WGSL)?);
            let normals_module = module(device, "engine normals", &composer.compose(NORMALS_WGSL)?);
            let occluder_module = module(
                device,
                "engine hiz depth",
                &composer.compose(include_str!("../wgsl/hiz_depth.wgsl"))?,
            );
            let diagnostic_module = module(
                device,
                "engine hiz diagnostic",
                &composer.compose(include_str!("../wgsl/hiz_diagnostic.wgsl"))?,
            );
            Ok((
                mesh_pipeline(
                    device,
                    "engine shadow",
                    &shadow_pipeline_layout,
                    &shadow_module,
                    None,
                    true,
                    false,
                ),
                mesh_pipeline(
                    device,
                    "engine motion",
                    &prepass_layout,
                    &motion_module,
                    Some((MOTION_FORMAT, None)),
                    true,
                    false,
                ),
                mesh_pipeline(
                    device,
                    "engine normals",
                    &prepass_layout,
                    &normals_module,
                    Some((NORMALS_FORMAT, None)),
                    true,
                    false,
                ),
                mesh_pipeline(
                    device,
                    "engine hiz depth",
                    &prepass_layout,
                    &occluder_module,
                    None,
                    true,
                    false,
                ),
                diagnostic_pipeline(device, &prepass_layout, &diagnostic_module),
            ))
        })?;
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("engine nearest clamp sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let white = GpuTexture::rgba8(device, &gpu.queue, "engine white", [1, 1], &[255; 4])?;
        Ok(Self {
            pipeline_layout,
            indirect_pipeline_layout,
            uniform_alignment: device.limits().min_uniform_buffer_offset_alignment,
            black_cube: None,
            black_lightmap: None,
            programs: std::array::from_fn(|_| HashMap::new()),
            next_program: 1,
            shadow,
            occluder_depth,
            diagnostic,
            shadow_layout,
            shadow_index: (index_buffer, index_group),
            motion,
            normals,
            sampler,
            white,
        })
    }

    /// Compile (or reuse) the program of a material source. Invalid shaders
    /// fail here, before anything is submitted.
    fn program(
        &mut self,
        gpu: &GpuContext,
        source: Option<&str>,
        indirect: bool,
        lightmapped: bool,
        surface: bool,
    ) -> Result<u64> {
        let key = source.unwrap_or(LIT_WGSL);
        let variant = if lightmapped { 2 } else { indirect as usize };
        let surface = surface && source.is_none();
        let layout = if indirect {
            self.indirect_pipeline_layout.as_ref()
        } else {
            Some(&self.pipeline_layout)
        };
        if let Some(program) = self.programs[variant].get_mut(key) {
            if surface && program.surface.is_none() {
                let layout = layout.context("indirect material layout unavailable")?;
                program.surface = Some(surface_program_pipeline(
                    &gpu.device,
                    layout,
                    indirect,
                    lightmapped,
                )?);
            }
            return Ok(program.id);
        }
        let composed = if lightmapped {
            ensure!(
                indirect && source.is_none(),
                "lightmaps need the native indirect path and the built-in lit shader"
            );
            compose_mesh_material(&lit_lightmap_source()?, true)?
        } else {
            compose_mesh_material(key, indirect)?
        };
        let device = &gpu.device;
        let layout = layout.context("indirect material layout unavailable")?;
        let (opaque, transparent) = scoped(device, || {
            let module = module(device, "engine material", &composed);
            Ok((
                mesh_pipeline(
                    device,
                    "engine opaque material",
                    layout,
                    &module,
                    Some((HDR_FORMAT, None)),
                    true,
                    lightmapped,
                ),
                mesh_pipeline(
                    device,
                    "engine transparent material",
                    layout,
                    &module,
                    Some((HDR_FORMAT, Some(wgpu::BlendState::ALPHA_BLENDING))),
                    false,
                    lightmapped,
                ),
            ))
        })
        .context("creating the material pipeline")?;
        let surface = if surface {
            Some(surface_program_pipeline(
                device,
                layout,
                indirect,
                lightmapped,
            )?)
        } else {
            None
        };
        let id = self.next_program;
        self.next_program += 1;
        self.programs[variant].insert(
            key.to_owned(),
            Program {
                id,
                opaque,
                transparent,
                surface,
            },
        );
        Ok(id)
    }

    fn pipeline(&self, program: u64, transparent: bool) -> Option<&wgpu::RenderPipeline> {
        self.programs
            .iter()
            .flat_map(|programs| programs.values())
            .find(|p| p.id == program)
            .map(|p| {
                if transparent {
                    &p.transparent
                } else {
                    &p.opaque
                }
            })
    }

    /// Validate every mesh, compile programs, sort, instance and upload one
    /// view's meshes. Nothing is encoded; errors leave `state` drawable from
    /// the previous frame's plan only if it is not used.
    pub fn prepare(
        &mut self,
        gpu: &GpuContext,
        layouts: &PipelineLayouts,
        state: &mut MeshViewState,
        frame: MeshPreparation<'_, '_>,
    ) -> Result<()> {
        let MeshPreparation {
            meshes,
            camera,
            reset_history,
            indirect,
            ambient,
            visibility,
            cull,
            clip_from_world,
            render_size,
            surface,
        } = frame;
        if let Some(input) = visibility {
            ensure!(
                input.len() == meshes.len(),
                "visibility metadata must match scene meshes"
            );
        }
        state.indirect_output = None;
        state.opaque_instances.clear();
        state.queries.clear();
        state.visibility_batches.clear();
        state.indirect_ranges.clear();
        state.occluders.clear();
        state.shadow_base = visibility.map(|_| Vec::new());
        ensure!(
            meshes.len() <= MAX_SCENE_MESHES,
            "at most {MAX_SCENE_MESHES} meshes per view"
        );
        let indirect_enabled = indirect.is_some();
        ensure!(
            !indirect_enabled || self.indirect_pipeline_layout.is_some(),
            "indirect material layout unavailable"
        );
        if state.indirect != indirect_enabled {
            state.invalidate_material_bindings();
        }
        state.indirect = indirect_enabled;
        if indirect_enabled && self.black_cube.is_none() {
            self.black_cube = Some(crate::indirect::black_cube(gpu));
        }
        if indirect_enabled && self.black_lightmap.is_none() {
            self.black_lightmap = Some(crate::indirect::black_lightmap(gpu));
        }
        let arena = MaterialArena::new(self.uniform_alignment, indirect_enabled);
        let mut ids = HashSet::with_capacity(meshes.len());
        let mut programs = Vec::with_capacity(meshes.len());
        let mut sources = HashSet::new();
        for mesh in meshes {
            ensure!(
                !mesh.id.is_empty() && ids.insert(mesh.id),
                "empty or duplicate mesh draw id: {}",
                mesh.id
            );
            ensure!(
                mesh.world_from_local.is_finite()
                    && mesh.world_from_local.determinant().abs() > 1e-8,
                "nonfinite model transform: {}",
                mesh.id
            );
            validate_params(&mesh.params).with_context(|| format!("mesh {}", mesh.id))?;
            if let Some(binding) = &mesh.lightmap {
                validate_lightmap(mesh, binding, indirect)
                    .with_context(|| format!("lightmap of mesh {}", mesh.id))?;
            }
            sources.insert(mesh.shader.unwrap_or(LIT_WGSL));
            ensure!(
                !indirect_enabled || sources.len() <= MAX_INDIRECT_MATERIALS,
                "indirect material shader budget exceeded"
            );
        }
        // Prune only the current variant: alternating native/legacy views must
        // not evict one another's compiled material pipelines every frame.
        self.programs[indirect_enabled as usize]
            .retain(|source, _| sources.contains(source.as_str()));
        if !meshes.iter().any(|mesh| mesh.lightmap.is_some()) {
            self.programs[2].clear();
        }
        for mesh in meshes {
            programs.push(
                self.program(
                    gpu,
                    mesh.shader,
                    indirect_enabled,
                    mesh.lightmap.is_some(),
                    surface,
                )
                .with_context(|| format!("material of mesh {}", mesh.id))?,
            );
        }

        // Draw order: opaque by id, then transparent back to front.
        let mut order: Vec<usize> = (0..meshes.len()).collect();
        let distance = |i: usize| {
            meshes[i]
                .world_from_local
                .w_axis
                .truncate()
                .distance_squared(camera)
        };
        order.sort_by(|&a, &b| {
            let (ma, mb) = (&meshes[a], &meshes[b]);
            ma.params
                .transparent
                .cmp(&mb.params.transparent)
                .then_with(|| {
                    if ma.params.transparent {
                        distance(b).total_cmp(&distance(a))
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| ma.id.cmp(mb.id))
        });

        // Distinct materials (program, textures, values) in first-use order.
        let mut material_index: HashMap<MaterialKey, u32> = HashMap::new();
        let mut material_bytes: Vec<u8> = Vec::new();
        let mut indirect_sources: HashMap<TextureKey, [Option<usize>; 2]> = HashMap::new();
        let mut keys = Vec::with_capacity(meshes.len());
        for &i in &order {
            let mesh = &meshes[i];
            let resolved = indirect
                .map(|scene| scene.resolve(mesh.world_from_local.w_axis.truncate(), ambient))
                .transpose()?;
            let lightmap_id = match (&mesh.lightmap, indirect) {
                (Some(binding), Some(scene)) => scene.lightmap(binding)?.id(),
                _ => 0,
            };
            let textures = TextureKey([
                mesh.base_color.as_ref().map_or(0, |t| t.id()),
                mesh.metallic_roughness.as_ref().map_or(0, |t| t.id()),
                mesh.normal_map.as_ref().map_or(0, |t| t.id()),
                resolved.as_ref().map_or(0, |r| r.key[0]),
                resolved.as_ref().map_or(0, |r| r.key[1]),
                resolved.as_ref().map_or(0, |r| r.key[2]),
                lightmap_id,
            ]);
            if let Some(value) = &resolved {
                indirect_sources.insert(textures, value.environments);
            }
            let (material, maps) = material_values(mesh);
            let mut bits = [0u32; 12];
            for (slot, value) in bits.iter_mut().zip(material.iter().chain(&maps)) {
                *slot = value.to_bits();
            }
            let indirect_bits = resolved.as_ref().map(|value| {
                bytemuck::cast_slice::<_, f32>(std::slice::from_ref(&value.uniform))
                    .iter()
                    .map(|v| v.to_bits())
                    .collect::<Vec<_>>()
            });
            let key = MaterialKey {
                program: programs[i],
                textures,
                values: bits,
                indirect: indirect_bits,
            };
            let index = if let Some(index) = material_index.get(&key) {
                *index
            } else {
                ensure!(
                    !indirect_enabled || material_index.len() < MAX_INDIRECT_MATERIALS,
                    "at most {MAX_INDIRECT_MATERIALS} distinct indirect materials per view"
                );
                let index = material_index.len() as u32;
                let start = material_bytes.len();
                let end = start as u64 + arena.stride;
                ensure!(
                    end <= gpu.device.limits().max_buffer_size && end <= u64::from(u32::MAX),
                    "material uniform arena exceeds device/dynamic-offset budget"
                );
                material_bytes.resize(end as usize, 0);
                material_bytes[start..start + 32].copy_from_slice(bytemuck::cast_slice(&material));
                let maps_at = start + arena.maps as usize;
                material_bytes[maps_at..maps_at + 16].copy_from_slice(bytemuck::cast_slice(&maps));
                if let Some(value) = &resolved {
                    let at = start + arena.indirect as usize;
                    material_bytes[at..at + INDIRECT_UNIFORM_BYTES as usize]
                        .copy_from_slice(bytemuck::bytes_of(&value.uniform));
                }
                material_index.insert(key, index);
                index
            };
            keys.push((
                mesh.mesh.id(),
                u64::from(index),
                mesh.params.transparent,
                textures,
            ));
        }

        // Instances: opaque groups by (mesh, material); transparent keeps
        // its sorted order and merges only neighbours.
        let split = order
            .iter()
            .position(|&i| meshes[i].params.transparent)
            .unwrap_or(order.len());
        let mut instances: Vec<GpuInstance> = Vec::with_capacity(meshes.len());
        let mut current_models = HashMap::with_capacity(meshes.len());
        state.opaque.clear();
        state.transparent.clear();
        let mut opaque_sources = Vec::with_capacity(split);
        for (range, grouping, transparent) in [
            (0..split, Grouping::ByKey, false),
            (split..order.len(), Grouping::Consecutive, true),
        ] {
            let group_input: Vec<(u64, u64)> =
                range.clone().map(|k| (keys[k].0, keys[k].1)).collect();
            for (members, _) in group_keys(&group_input, grouping) {
                let first = members[0] + range.start;
                let start = instances.len() as u32;
                for &member in &members {
                    let source = order[member + range.start];
                    let mesh = &meshes[source];
                    let model = mesh.world_from_local;
                    let previous = if reset_history {
                        model
                    } else {
                        state.previous_models.get(mesh.id).copied().unwrap_or(model)
                    };
                    current_models.insert(mesh.id.to_owned(), model);
                    let [lightmap_flags, lightmap_scale, lightmap_offset] = mesh
                        .lightmap
                        .as_ref()
                        .map_or([0; 3], LightmapBinding::instance_words);
                    instances.push(GpuInstance {
                        world_from_local: model.to_cols_array_2d(),
                        normal_from_local: model.inverse().transpose().to_cols_array_2d(),
                        previous_world_from_local: previous.to_cols_array_2d(),
                        params: [
                            id_hash(mesh.id),
                            lightmap_flags,
                            lightmap_scale,
                            lightmap_offset,
                        ],
                    });
                    if !transparent {
                        let instance_index = instances.len() as u32 - 1;
                        opaque_sources.push(source);
                        if mesh.params.cast_shadows
                            && let Some(shadows) = &mut state.shadow_base
                        {
                            shadows.push((
                                visibility.unwrap()[source]
                                    .shadow_mesh
                                    .clone()
                                    .unwrap_or_else(|| mesh.mesh.clone()),
                                instance_index,
                            ));
                        }
                    }
                }
                let mesh = &meshes[order[first]];
                let batch = Batch {
                    mesh: mesh.mesh.clone(),
                    program: programs[order[first]],
                    lightmapped: mesh.lightmap.is_some(),
                    lit: mesh.shader.is_none(),
                    material: keys[first].1 as u32,
                    textures: keys[first].3,
                    instances: start..instances.len() as u32,
                    casts: mesh.params.cast_shadows && !transparent,
                    source: order[first],
                };
                if transparent {
                    state.transparent.push(batch);
                } else {
                    state.opaque.push(batch);
                }
            }
        }
        state.pending_models = Some(current_models);
        state.draws = meshes.len();
        // Casters are drawn one by one only when some keep level-zero geometry;
        // otherwise the instanced batches already draw exactly their meshes.
        if let Some(input) = visibility
            && !opaque_sources.iter().any(|&source| {
                meshes[source].params.cast_shadows && input[source].shadow_mesh.is_some()
            })
        {
            state.shadow_base = None;
        }
        if let Some(input) = visibility.filter(|_| cull) {
            state
                .opaque_instances
                .extend_from_slice(&instances[..opaque_sources.len()]);
            for &source in &opaque_sources {
                let mesh = &meshes[source];
                // Custom material code may displace vertices or discard
                // fragments, so its authored bounds are not trustworthy: it
                // stays a visible candidate.
                let query = match input[source].bounds {
                    Some((min, max)) if mesh.shader.is_none() => project_bounds(
                        clip_from_world,
                        mesh.world_from_local,
                        glam::Vec3::from_array(min),
                        glam::Vec3::from_array(max),
                        render_size,
                    ),
                    _ => VisibilityQuery::new([0; 4], 0.0, true),
                };
                state.queries.push(query);
            }
            for batch in &state.opaque {
                let first = state.visibility_batches.len();
                let mut start = batch.instances.start;
                while start < batch.instances.end {
                    let end = (start + MAX_INSTANCES_PER_BATCH).min(batch.instances.end);
                    state.visibility_batches.push(VisibilityBatch {
                        mesh: batch.mesh.clone(),
                        instances: start..end,
                    });
                    start = end;
                }
                state
                    .indirect_ranges
                    .push(first..state.visibility_batches.len());
            }
            let mut marked: Vec<_> = opaque_sources
                .iter()
                .enumerate()
                .filter(|(_, source)| input[**source].occluder)
                .collect();
            marked.sort_by(|a, b| meshes[*a.1].id.cmp(meshes[*b.1].id));
            let mut triangles = 0u32;
            for (instance, &source) in marked {
                let mesh = &meshes[source];
                let count = mesh.mesh.count / 3;
                if state.occluders.len() == MAX_OCCLUDERS {
                    break;
                }
                if mesh.shader.is_none()
                    && !mesh.params.transparent
                    && input[source].bounds.is_some()
                    && triangles
                        .checked_add(count)
                        .is_some_and(|sum| sum <= MAX_OCCLUDER_TRIANGLES)
                {
                    triangles += count;
                    state.occluders.push((mesh.mesh.clone(), instance as u32));
                    // A certified depth writer must not query against itself.
                    state.queries[instance] = VisibilityQuery::new([0; 4], 0.0, true);
                }
            }
        }

        // Uploads.
        let device = &gpu.device;
        if instances.is_empty() {
            instances.push(GpuInstance::zeroed_instance());
        }
        let bytes: &[u8] = bytemuck::cast_slice(&instances);
        if state
            .instances
            .as_ref()
            .is_none_or(|(_, cap, _)| *cap < bytes.len() as u64)
        {
            let capacity = (bytes.len() as u64).next_power_of_two();
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("engine instances"),
                size: capacity,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("engine instances"),
                layout: &layouts.instances,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            state.instances = Some((buffer, capacity, group));
        }
        if let Some((buffer, _, _)) = &state.instances {
            gpu.queue.write_buffer(buffer, 0, bytes);
        }
        if material_bytes.is_empty() {
            material_bytes.resize(arena.stride as usize, 0);
        }
        if state
            .params
            .as_ref()
            .is_none_or(|(_, cap, _)| *cap < material_bytes.len() as u64)
        {
            let capacity = (material_bytes.len() as u64)
                .next_power_of_two()
                .min(device.limits().max_buffer_size);
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("engine material uniforms"),
                size: capacity,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let binding = |size| {
                wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(size),
                })
            };
            let mut entries = vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: binding(32),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: binding(16),
                },
            ];
            let layout = if indirect_enabled {
                entries.push(wgpu::BindGroupEntry {
                    binding: 1,
                    resource: binding(INDIRECT_UNIFORM_BYTES),
                });
                &layouts
                    .indirect_material
                    .as_ref()
                    .context("indirect layouts missing")?
                    .params
            } else {
                &layouts.material_params
            };
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("engine material uniforms"),
                layout,
                entries: &entries,
            });
            state.params = Some((buffer, capacity, group));
        }
        if let Some((buffer, _, _)) = &state.params {
            gpu.queue.write_buffer(buffer, 0, &material_bytes);
        }
        // Texture bind groups referenced this frame; others are released.
        let mut live = HashSet::new();
        for batch in state.opaque.iter().chain(&state.transparent) {
            live.insert(batch.textures);
            if state.texture_groups.contains_key(&batch.textures) {
                continue;
            }
            let mesh = &meshes[batch.source];
            let white = &self.white;
            let base = mesh.base_color.as_ref().unwrap_or(white);
            let mr = mesh.metallic_roughness.as_ref().unwrap_or(white);
            let normal = mesh.normal_map.as_ref().unwrap_or(white);
            let mut entries = vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&base.view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&mr.linear_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&normal.linear_view),
                },
            ];
            let layout = if let Some(scene) = indirect {
                let environments = indirect_sources
                    .get(&batch.textures)
                    .context("resolved indirect textures missing")?;
                let black = self.black_cube.as_ref().context("neutral cube missing")?;
                let black_lightmap = self
                    .black_lightmap
                    .as_ref()
                    .context("neutral lightmap missing")?;
                let lightmap_view = match &mesh.lightmap {
                    Some(binding) => &scene.lightmap(binding)?.view,
                    None => black_lightmap,
                };
                let source = |slot: usize| {
                    environments[slot].map_or(black, |i| &scene.resources().environments[i].view)
                };
                entries.extend([
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(source(0)),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(source(1)),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::TextureView(&scene.resources().brdf.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: wgpu::BindingResource::Sampler(&scene.resources().sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: wgpu::BindingResource::TextureView(lightmap_view),
                    },
                ]);
                &layouts
                    .indirect_material
                    .as_ref()
                    .context("indirect layouts missing")?
                    .textures
            } else {
                &layouts.material_textures
            };
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("engine material textures"),
                layout,
                entries: &entries,
            });
            state.texture_groups.insert(batch.textures, group);
        }
        state.texture_groups.retain(|key, _| live.contains(key));
        Ok(())
    }

    /// Bind a batch's texture group (1) and dynamic material offsets (2).
    fn bind_batch_material(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        state: &MeshViewState,
        params: &wgpu::BindGroup,
        batch: &Batch,
    ) {
        let arena = MaterialArena::new(self.uniform_alignment, state.indirect);
        let offset = u64::from(batch.material) * arena.stride;
        pass.set_bind_group(1, &state.texture_groups[&batch.textures], &[]);
        if state.indirect {
            pass.set_bind_group(
                2,
                params,
                &[
                    offset as u32,
                    (offset + arena.indirect) as u32,
                    (offset + arena.maps) as u32,
                ],
            );
        } else {
            pass.set_bind_group(2, params, &[offset as u32, (offset + arena.maps) as u32]);
        }
    }

    fn surface_pipeline(&self, program: u64) -> Option<&wgpu::RenderPipeline> {
        self.programs
            .iter()
            .flat_map(|programs| programs.values())
            .find(|p| p.id == program)
            .and_then(|p| p.surface.as_ref())
    }

    /// The opaque built-in lit batches through their surface-material
    /// pipelines (shaded normal, roughness, F0, fallback specular). Draws the
    /// same compacted instances as [`Self::draw_opaque`] when Hi-Z indirect
    /// draws are active; custom-shader batches are skipped.
    pub fn draw_surface_material(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
    ) -> Result<DrawStats> {
        let mut stats = DrawStats::default();
        let (Some((_, _, instances)), Some((_, _, params))) = (&state.instances, &state.params)
        else {
            return Ok(stats);
        };
        pass.set_bind_group(0, view, &[]);
        pass.set_bind_group(3, instances, &[]);
        let mut current = None;
        for (index, batch) in state.opaque.iter().enumerate() {
            if !batch.lit {
                continue;
            }
            let Some(pipeline) = self.surface_pipeline(batch.program) else {
                continue;
            };
            if current != Some(batch.program) {
                pass.set_pipeline(pipeline);
                current = Some(batch.program);
            }
            self.bind_batch_material(pass, state, params, batch);
            if batch.lightmapped {
                batch.mesh.bind_uv2(pass);
            }
            match &state.indirect_output {
                Some(output) => {
                    for segment in state.indirect_ranges[index].clone() {
                        output.draw_batch(pass, segment)?;
                        stats.draw_calls += 1;
                    }
                    stats.instances += batch.instances.len();
                }
                None => {
                    batch.mesh.draw(pass, batch.instances.clone());
                    stats.draw_calls += 1;
                    stats.instances += batch.instances.len();
                }
            }
        }
        Ok(stats)
    }

    fn draw_batches(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
        batches: &[Batch],
        transparent: bool,
    ) -> DrawStats {
        let mut stats = DrawStats::default();
        let (Some((_, _, instances)), Some((_, _, params))) = (&state.instances, &state.params)
        else {
            return stats;
        };
        pass.set_bind_group(0, view, &[]);
        pass.set_bind_group(3, instances, &[]);
        let mut current = None;
        for batch in batches {
            let Some(pipeline) = self.pipeline(batch.program, transparent) else {
                continue;
            };
            if current != Some(batch.program) {
                pass.set_pipeline(pipeline);
                current = Some(batch.program);
            }
            self.bind_batch_material(pass, state, params, batch);
            if batch.lightmapped {
                batch.mesh.bind_uv2(pass);
            }
            batch.mesh.draw(pass, batch.instances.clone());
            stats.draw_calls += 1;
            stats.instances += batch.instances.len();
        }
        stats
    }

    pub fn draw_opaque(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
    ) -> Result<DrawStats> {
        let Some(output) = &state.indirect_output else {
            return Ok(self.draw_batches(pass, view, state, &state.opaque, false));
        };
        let Some((_, _, params)) = &state.params else {
            return Ok(DrawStats::default());
        };
        let mut stats = DrawStats::default();
        pass.set_bind_group(0, view, &[]);
        let mut current = None;
        for (batch, segments) in state.opaque.iter().zip(&state.indirect_ranges) {
            let Some(pipeline) = self.pipeline(batch.program, false) else {
                continue;
            };
            if current != Some(batch.program) {
                pass.set_pipeline(pipeline);
                current = Some(batch.program);
            }
            self.bind_batch_material(pass, state, params, batch);
            for index in segments.clone() {
                output.draw_batch(pass, index)?;
                stats.draw_calls += 1;
            }
            // The GPU survivor count is not read back synchronously. This is
            // the candidate count, not a claim about drawn instances.
            stats.instances += batch.instances.len();
        }
        Ok(stats)
    }

    pub fn draw_transparent(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
    ) -> DrawStats {
        self.draw_batches(pass, view, state, &state.transparent, true)
    }

    /// Depth-only casters into atlas layer `shadow` (the shadow list index).
    pub fn draw_shadow(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
        shadow: u32,
        alignment: u32,
    ) -> DrawStats {
        let mut stats = DrawStats::default();
        let Some((_, _, instances)) = &state.instances else {
            return stats;
        };
        pass.set_pipeline(&self.shadow);
        pass.set_bind_group(0, view, &[]);
        pass.set_bind_group(1, &self.shadow_index.1, &[shadow * alignment]);
        pass.set_bind_group(3, instances, &[]);
        if let Some(shadows) = &state.shadow_base {
            for (mesh, index) in shadows {
                mesh.draw(pass, *index..*index + 1);
                stats.draw_calls += 1;
                stats.instances += 1;
            }
        } else {
            for batch in state.opaque.iter().filter(|b| b.casts) {
                batch.mesh.draw(pass, batch.instances.clone());
                stats.draw_calls += 1;
                stats.instances += batch.instances.len();
            }
        }
        stats
    }

    /// Opaque meshes with an engine prepass pipeline (motion or normals).
    pub fn draw_prepass(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
        normals: bool,
    ) -> DrawStats {
        let mut stats = DrawStats::default();
        let Some((_, _, instances)) = &state.instances else {
            return stats;
        };
        pass.set_pipeline(if normals { &self.normals } else { &self.motion });
        pass.set_bind_group(0, view, &[]);
        pass.set_bind_group(3, instances, &[]);
        for batch in &state.opaque {
            batch.mesh.draw(pass, batch.instances.clone());
            stats.draw_calls += 1;
            stats.instances += batch.instances.len();
        }
        stats
    }

    #[allow(dead_code)]
    pub fn shadow_layout(&self) -> &wgpu::BindGroupLayout {
        &self.shadow_layout
    }
}

impl GpuInstance {
    fn zeroed_instance() -> Self {
        bytemuck::Zeroable::zeroed()
    }
}

/// `EngineMaterial` (tint, options) and `maps` of a mesh.
fn material_values(mesh: &SceneMesh<'_>) -> ([f32; 8], [f32; 4]) {
    let p = &mesh.params;
    let flag = |b: bool| if b { 1.0 } else { 0.0 };
    (
        [
            p.tint[0],
            p.tint[1],
            p.tint[2],
            p.tint[3],
            flag(p.unlit),
            p.metallic,
            p.roughness,
            flag(p.receive_shadows),
        ],
        [
            flag(mesh.normal_map.is_some()),
            p.normal_scale,
            flag(mesh.metallic_roughness.is_some()),
            0.0,
        ],
    )
}

/// Checks a mesh's lightmap binding against the draw and the view's indirect set.
fn validate_lightmap(
    mesh: &SceneMesh<'_>,
    binding: &LightmapBinding,
    indirect: Option<&IndirectScene>,
) -> Result<()> {
    ensure!(
        mesh.shader.is_none(),
        "lightmaps apply only to the built-in lit shader, not to custom material shaders"
    );
    let scene = indirect.context("a lightmap needs an indirect scene configured on the view")?;
    scene.lightmap(binding)?;
    ensure!(
        mesh.mesh.has_uv2(),
        "the mesh has no second UV set (UV2) to address the lightmap"
    );
    Ok(())
}

/// Range checks of the built-in material values.
pub fn validate_params(params: &MaterialParams) -> Result<()> {
    ensure!(
        params
            .tint
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            && (0.0..=1.0).contains(&params.metallic)
            && (0.0..=1.0).contains(&params.roughness)
            && params.normal_scale.is_finite()
            && (0.0..=10.0).contains(&params.normal_scale),
        "material values must be finite: tint, metallic and roughness in 0..1, normal scale in 0..10"
    );
    Ok(())
}

/// FNV-1a of a draw id (the `EngineInstance.params.x` picking id).
pub fn id_hash(id: &str) -> u32 {
    id.bytes().fold(0x811c_9dc5u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}
