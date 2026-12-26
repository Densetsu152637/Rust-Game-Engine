//! Programs and pipelines of the mesh path: material programs, the shadow,
//! motion, normals, occluder-depth and diagnostic pipelines.

use super::{MeshRenderer, Program, ProgramVariant};
use crate::context::PipelineLayouts;
use crate::error::{Context, Result, ensure};
use crate::resources::{ENGINE_UV2_LAYOUT, ENGINE_VERTEX_LAYOUT, GpuTexture};
use crate::scoped;
use crate::shader::{
    LIT_WGSL, MOTION_WGSL, NORMALS_WGSL, SHADOW_WGSL, ShaderComposer, SurfaceOutput,
    compose_mesh_material, lit_lightmap_source, lit_surface_source,
};
use crate::targets::{
    DEPTH_FORMAT, HDR_FORMAT, MOTION_FORMAT, NORMALS_FORMAT, SURFACE_MATERIAL_FORMAT,
};
use engine_render_wgpu::GpuContext;
use std::collections::HashMap;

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

const PREVIOUS_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: ENGINE_VERTEX_LAYOUT.array_stride,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![4 => Float32x3],
};

/// Inputs of [`mesh_pipeline`]: one engine-vertex mesh pipeline.
struct MeshPipeline<'a> {
    label: &'a str,
    layout: &'a wgpu::PipelineLayout,
    module: &'a wgpu::ShaderModule,
    /// Colour target and blend; `None` builds a depth-only pipeline.
    target: Option<(wgpu::TextureFormat, Option<wgpu::BlendState>)>,
    depth_write: bool,
    /// Bind the second (lightmap) UV vertex buffer.
    uv2: bool,
    entry: &'static str,
}

fn mesh_pipeline(device: &wgpu::Device, desc: MeshPipeline<'_>) -> wgpu::RenderPipeline {
    let MeshPipeline {
        label,
        layout,
        module,
        target,
        depth_write,
        uv2,
        entry,
    } = desc;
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
            entry_point: Some(entry),
            compilation_options: Default::default(),
            buffers: if entry == "vs_deformed" {
                &[Some(ENGINE_VERTEX_LAYOUT), Some(PREVIOUS_LAYOUT)]
            } else if uv2 {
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

const CLEAR_GUIDES: &str = concat!(
    include_str!("../../wgsl/hiz_depth.wgsl"),
    "
struct EmptyGuides {
    @location(0) normal_roughness: vec4<f32>,
    @location(1) specular: vec4<f32>,
    @location(2) diffuse: vec4<f32>,
}
@fragment fn fs_main() -> EmptyGuides { return EmptyGuides(); }"
);

/// Custom shaders have no material contract. Rasterize the same geometry
/// as the depth prepass so a later coplanar draw erases previous guides.
fn clear_guide_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> Result<wgpu::RenderPipeline> {
    let source = ShaderComposer::new().compose(CLEAR_GUIDES)?;
    scoped(device, || {
        let module = module(device, "engine empty guides", &source);
        Ok(surface_material_pipeline(device, layout, &module, false))
    })
}

/// Compile the surface-material variant of the built-in lit program.
fn surface_program_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    indirect: bool,
    lightmapped: bool,
    output: SurfaceOutput,
) -> Result<wgpu::RenderPipeline> {
    let lit = if lightmapped {
        lit_lightmap_source()?
    } else {
        LIT_WGSL.to_owned()
    };
    let composed = compose_mesh_material(&lit_surface_source(&lit, output)?, indirect)?;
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

/// Material pipeline layouts: legacy and (when available) native indirect.
fn material_layouts(
    device: &wgpu::Device,
    layouts: &PipelineLayouts,
) -> (wgpu::PipelineLayout, Option<wgpu::PipelineLayout>) {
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
    (pipeline_layout, indirect_pipeline_layout)
}

/// The shadow-index layout and its uniform buffer of per-shadow indices at
/// dynamic offsets.
fn shadow_indices(gpu: &GpuContext) -> (wgpu::BindGroupLayout, (wgpu::Buffer, wgpu::BindGroup)) {
    let device = &gpu.device;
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
    (shadow_layout, (index_buffer, index_group))
}

/// The fixed (non-material) pipelines of the mesh path.
struct PassPipelines {
    shadow: wgpu::RenderPipeline,
    motion: wgpu::RenderPipeline,
    deformed: wgpu::RenderPipeline,
    reset_motion: wgpu::RenderPipeline,
    normals: wgpu::RenderPipeline,
    occluder_depth: wgpu::RenderPipeline,
    diagnostic: wgpu::RenderPipeline,
}

fn pass_pipelines(
    device: &wgpu::Device,
    layouts: &PipelineLayouts,
    shadow_layout: &wgpu::BindGroupLayout,
) -> Result<PassPipelines> {
    let composer = ShaderComposer::new();
    let shadow_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("engine shadow layout"),
        bind_group_layouts: &[
            Some(&layouts.view),
            Some(shadow_layout),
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
    scoped(device, || {
        let shadow_module = module(device, "engine shadow", &composer.compose(SHADOW_WGSL)?);
        let motion_module = module(device, "engine motion", &composer.compose(MOTION_WGSL)?);
        let normals_module = module(device, "engine normals", &composer.compose(NORMALS_WGSL)?);
        let occluder_module = module(
            device,
            "engine hiz depth",
            &composer.compose(include_str!("../../wgsl/hiz_depth.wgsl"))?,
        );
        let diagnostic_module = module(
            device,
            "engine hiz diagnostic",
            &composer.compose(include_str!("../../wgsl/hiz_diagnostic.wgsl"))?,
        );
        let prepass = |label, module, target| MeshPipeline {
            label,
            layout: &prepass_layout,
            module,
            target,
            depth_write: true,
            uv2: false,
            entry: "vs_main",
        };
        let motion = |entry| {
            mesh_pipeline(
                device,
                MeshPipeline {
                    entry,
                    ..prepass("engine motion", &motion_module, Some((MOTION_FORMAT, None)))
                },
            )
        };
        Ok(PassPipelines {
            shadow: mesh_pipeline(
                device,
                MeshPipeline {
                    layout: &shadow_pipeline_layout,
                    ..prepass("engine shadow", &shadow_module, None)
                },
            ),
            motion: motion("vs_main"),
            deformed: motion("vs_deformed"),
            reset_motion: motion("vs_reset"),
            normals: mesh_pipeline(
                device,
                prepass(
                    "engine normals",
                    &normals_module,
                    Some((NORMALS_FORMAT, None)),
                ),
            ),
            occluder_depth: mesh_pipeline(
                device,
                prepass("engine hiz depth", &occluder_module, None),
            ),
            diagnostic: diagnostic_pipeline(device, &prepass_layout, &diagnostic_module),
        })
    })
}

impl MeshRenderer {
    pub fn new(gpu: &GpuContext, layouts: &PipelineLayouts) -> Result<Self> {
        let device = &gpu.device;
        let (pipeline_layout, indirect_pipeline_layout) = material_layouts(device, layouts);
        let (shadow_layout, shadow_index) = shadow_indices(gpu);
        let PassPipelines {
            shadow,
            motion,
            deformed,
            reset_motion,
            normals,
            occluder_depth,
            diagnostic,
        } = pass_pipelines(device, layouts, &shadow_layout)?;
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
            batching: true,
            incremental: false,
            uniform_alignment: device.limits().min_uniform_buffer_offset_alignment,
            black_cube: None,
            black_lightmap: None,
            programs: std::array::from_fn(|_| HashMap::new()),
            next_program: 1,
            clear_guides: [None, None],
            shadow,
            occluder_depth,
            diagnostic,
            shadow_layout,
            shadow_index,
            motion,
            deformed,
            reset_motion,
            normals,
            sampler,
            white,
        })
    }

    /// Compile (or reuse) the program of a material source. Invalid shaders
    /// fail here, before anything is submitted.
    pub(super) fn program(
        &mut self,
        gpu: &GpuContext,
        source: Option<&str>,
        variant: ProgramVariant,
        lightmapped: bool,
    ) -> Result<u64> {
        let key = source.unwrap_or(LIT_WGSL);
        let indirect = variant.indirect;
        let slot = variant.cache_slot(lightmapped);
        let layout = if indirect {
            self.indirect_pipeline_layout.as_ref()
        } else {
            Some(&self.pipeline_layout)
        };
        let clear = &mut self.clear_guides[usize::from(indirect)];
        if variant.guides && source.is_some() && clear.is_none() {
            let layout = layout.context("indirect material layout unavailable")?;
            *clear = Some(clear_guide_pipeline(&gpu.device, layout)?);
        }
        let prepare = |program: &mut Program| -> Result<()> {
            if source.is_none() {
                let layout = layout.context("indirect material layout unavailable")?;
                let compile = |output| {
                    surface_program_pipeline(&gpu.device, layout, indirect, lightmapped, output)
                };
                if variant.surface && program.surface.is_none() {
                    program.surface = Some(compile(SurfaceOutput::Specular)?);
                }
                if variant.guides && program.guides.is_none() {
                    program.guides = Some(compile(SurfaceOutput::Diffuse)?);
                }
            }
            Ok(())
        };
        if let Some(program) = self.programs[slot].get_mut(key) {
            prepare(program)?;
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
                    MeshPipeline {
                        label: "engine opaque material",
                        layout,
                        module: &module,
                        target: Some((HDR_FORMAT, None)),
                        depth_write: true,
                        uv2: lightmapped,
                        entry: "vs_main",
                    },
                ),
                mesh_pipeline(
                    device,
                    MeshPipeline {
                        label: "engine transparent material",
                        layout,
                        module: &module,
                        target: Some((HDR_FORMAT, Some(wgpu::BlendState::ALPHA_BLENDING))),
                        depth_write: false,
                        uv2: lightmapped,
                        entry: "vs_main",
                    },
                ),
            ))
        })
        .context("creating the material pipeline")?;
        let id = self.next_program;
        let mut program = Program {
            id,
            opaque,
            transparent,
            surface: None,
            guides: None,
        };
        prepare(&mut program)?;
        self.next_program += 1;
        self.programs[slot].insert(key.to_owned(), program);
        Ok(id)
    }

    pub(super) fn pipeline(
        &self,
        program: u64,
        transparent: bool,
    ) -> Option<&wgpu::RenderPipeline> {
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

    pub(super) fn surface_pipeline(
        &self,
        program: u64,
        output: SurfaceOutput,
    ) -> Option<&wgpu::RenderPipeline> {
        self.programs
            .iter()
            .flat_map(|programs| programs.values())
            .find(|p| p.id == program)
            .and_then(|p| match output {
                SurfaceOutput::Specular => p.surface.as_ref(),
                SurfaceOutput::Diffuse => p.guides.as_ref(),
            })
    }

    #[allow(dead_code)]
    pub fn shadow_layout(&self) -> &wgpu::BindGroupLayout {
        &self.shadow_layout
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_coverage_uses_a_valid_depth_prepass_variant() {
        let source = ShaderComposer::new().compose(CLEAR_GUIDES).unwrap();
        crate::validate_wgsl(&source).unwrap();
    }
}
