//! Per-view frame preparation of the mesh path: validation, program
//! compilation, draw order, material arena, instancing, visibility and uploads.

use super::upload::{UploadInputs, upload_instances, upload_materials};
use super::{
    Batch, GpuInstance, MAX_SCENE_MESHES, MaterialKey, MeshPreparation, MeshRenderer,
    MeshViewState, ProgramVariant, SceneMesh, TextureKey, id_hash, material_values,
    validate_lightmap, validate_params,
};
use crate::context::PipelineLayouts;
use crate::error::{Context, Result, ensure};
use crate::indirect::{
    INDIRECT_UNIFORM_BYTES, IndirectScene, LightmapBinding, MAX_INDIRECT_MATERIALS, MaterialArena,
};
use crate::instance_upload::mesh_groups;
use crate::instancing::Grouping;
use crate::shader::LIT_WGSL;
use crate::visibility::project::project_bounds;
use crate::visibility::{
    MAX_INSTANCES_PER_BATCH, MAX_OCCLUDER_TRIANGLES, MAX_OCCLUDERS, MeshVisibility, VisibilityBatch,
};
use engine_render_hiz::VisibilityQuery;
use engine_render_wgpu::GpuContext;
use glam::Mat4;
use std::collections::{HashMap, HashSet};

/// Draw key of one sorted mesh: mesh id, material index, transparency and
/// texture set.
type DrawKey = (u64, u64, bool, TextureKey);

/// The frame's distinct materials in first-use order.
struct MaterialTable {
    /// Material uniform arena, one `arena.stride` slot per material.
    bytes: Vec<u8>,
    /// Indirect environment sources of each resolved texture set.
    indirect_sources: HashMap<TextureKey, [Option<usize>; 2]>,
    /// One key per entry of the draw order.
    keys: Vec<DrawKey>,
}

/// Inputs of [`MeshRenderer::material_table`].
struct MaterialInputs<'a, 'm> {
    gpu: &'a GpuContext,
    meshes: &'a [SceneMesh<'m>],
    order: &'a [usize],
    programs: &'a [u64],
    indirect: Option<&'a IndirectScene>,
    ambient: glam::Vec3,
    arena: &'a MaterialArena,
}

/// Inputs of [`build_batches`].
struct BatchInputs<'a, 'm> {
    meshes: &'a [SceneMesh<'m>],
    order: &'a [usize],
    keys: &'a [DrawKey],
    batching: bool,
    guides: bool,
    programs: &'a [u64],
    reset_history: bool,
    visibility: Option<&'a [MeshVisibility]>,
}

/// Inputs of [`build_visibility`].
struct CullInputs<'a, 'm> {
    meshes: &'a [SceneMesh<'m>],
    input: &'a [MeshVisibility],
    opaque_sources: &'a [usize],
    instances: &'a [GpuInstance],
    clip_from_world: Mat4,
    render_size: [u32; 2],
}

impl MeshRenderer {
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
            guides,
        } = frame;
        self.begin_frame(gpu, state, &frame_check(meshes, indirect, visibility))?;
        if self.incremental {
            state.scratch.get_or_insert_default();
        } else {
            state.scratch = None;
            state.previous_upload = Vec::new();
            state.staging = Vec::new();
            state.sources = Vec::new();
        }
        let indirect_enabled = indirect.is_some();
        let arena = MaterialArena::new(self.uniform_alignment, indirect_enabled);
        let sources = validate_meshes(meshes, indirect)?;
        let variant = ProgramVariant {
            indirect: indirect_enabled,
            surface,
            guides,
        };
        let programs = self.compile_programs(gpu, meshes, &sources, variant)?;
        let order = draw_order(meshes, camera);
        let MaterialTable {
            bytes: material_bytes,
            indirect_sources,
            keys,
        } = self.material_table(MaterialInputs {
            gpu,
            meshes,
            order: &order,
            programs: &programs,
            indirect,
            ambient,
            arena: &arena,
        })?;
        let (instances, opaque_sources) = build_batches(
            state,
            BatchInputs {
                meshes,
                order: &order,
                keys: &keys,
                batching: self.batching,
                guides,
                programs: &programs,
                reset_history,
                visibility,
            },
        );
        if let Some(input) = visibility.filter(|_| cull) {
            build_visibility(
                state,
                CullInputs {
                    meshes,
                    input,
                    opaque_sources: &opaque_sources,
                    instances: &instances,
                    clip_from_world,
                    render_size,
                },
            );
        }
        let uploads = UploadInputs {
            gpu,
            layouts,
            meshes,
            indirect,
        };
        state.sources = opaque_sources;
        upload_instances(&uploads, state, instances);
        upload_materials(&uploads, state, material_bytes, &arena)?;
        self.upload_texture_groups(&uploads, state, &indirect_sources)
    }

    /// Frame-level checks and the per-frame reset of `state`, in the order
    /// the checks report.
    fn begin_frame(
        &mut self,
        gpu: &GpuContext,
        state: &mut MeshViewState,
        check: &FrameCheck,
    ) -> Result<()> {
        if let Some(len) = check.visibility {
            ensure!(
                len == check.meshes,
                "visibility metadata must match scene meshes"
            );
        }
        state.indirect_output = None;
        state.opaque_instances.clear();
        state.queries.clear();
        state.visibility_batches.clear();
        state.indirect_ranges.clear();
        state.occluders.clear();
        state.shadow_base = check.visibility.map(|_| Vec::new());
        ensure!(
            check.meshes <= MAX_SCENE_MESHES,
            "at most {MAX_SCENE_MESHES} meshes per view"
        );
        let indirect_enabled = check.indirect;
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
        Ok(())
    }

    /// Prune unused programs and compile (or reuse) one program per mesh.
    fn compile_programs(
        &mut self,
        gpu: &GpuContext,
        meshes: &[SceneMesh<'_>],
        sources: &HashSet<&str>,
        variant: ProgramVariant,
    ) -> Result<Vec<u64>> {
        // Prune only the current variant: alternating native/legacy views must
        // not evict one another's compiled material pipelines every frame.
        self.programs[variant.cache_slot(false)]
            .retain(|source, _| sources.contains(source.as_str()));
        if !meshes.iter().any(|mesh| mesh.lightmap.is_some()) {
            self.programs[ProgramVariant::LIGHTMAPPED_SLOT].clear();
        }
        let mut programs = Vec::with_capacity(meshes.len());
        for mesh in meshes {
            programs.push(
                self.program(gpu, mesh.shader, variant, mesh.lightmap.is_some())
                    .with_context(|| format!("material of mesh {}", mesh.id))?,
            );
        }
        Ok(programs)
    }

    /// Distinct materials (program, textures, values) in first-use order.
    fn material_table(&self, inputs: MaterialInputs<'_, '_>) -> Result<MaterialTable> {
        let MaterialInputs {
            gpu,
            meshes,
            order,
            programs,
            indirect,
            ambient,
            arena,
        } = inputs;
        let indirect_enabled = indirect.is_some();
        let mut material_index: HashMap<MaterialKey, u32> = HashMap::new();
        let mut material_bytes: Vec<u8> = Vec::new();
        let mut indirect_sources: HashMap<TextureKey, [Option<usize>; 2]> = HashMap::new();
        let mut keys = Vec::with_capacity(meshes.len());
        for &i in order {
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
            let mut bits = [0u32; 24];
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
                material_bytes[start..start + super::MATERIAL_BYTES as usize]
                    .copy_from_slice(bytemuck::cast_slice(&material));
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
        Ok(MaterialTable {
            bytes: material_bytes,
            indirect_sources,
            keys,
        })
    }
}

/// The frame-level facts [`MeshRenderer::begin_frame`] checks.
struct FrameCheck {
    meshes: usize,
    visibility: Option<usize>,
    indirect: bool,
}

fn frame_check(
    meshes: &[SceneMesh<'_>],
    indirect: Option<&IndirectScene>,
    visibility: Option<&[MeshVisibility]>,
) -> FrameCheck {
    FrameCheck {
        meshes: meshes.len(),
        visibility: visibility.map(<[MeshVisibility]>::len),
        indirect: indirect.is_some(),
    }
}

/// Per-mesh validation; returns the distinct material sources of the frame.
fn validate_meshes<'m>(
    meshes: &[SceneMesh<'m>],
    indirect: Option<&IndirectScene>,
) -> Result<HashSet<&'m str>> {
    let indirect_enabled = indirect.is_some();
    let mut ids = HashSet::with_capacity(meshes.len());
    let mut sources = HashSet::new();
    for mesh in meshes {
        ensure!(
            !mesh.id.is_empty() && ids.insert(mesh.id),
            "empty or duplicate mesh draw id: {}",
            mesh.id
        );
        ensure!(
            mesh.world_from_local.is_finite() && mesh.world_from_local.determinant().abs() > 1e-8,
            "nonfinite model transform: {}",
            mesh.id
        );
        validate_params(&mesh.params).with_context(|| format!("mesh {}", mesh.id))?;
        ensure!(
            !mesh.params.subsurface.is_some_and(|s| s.thickness_from_red)
                || mesh.metallic_roughness.is_some(),
            "mesh {} needs a metallic-roughness map for red-channel thickness",
            mesh.id
        );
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
    Ok(sources)
}

/// Draw order: opaque by id, then transparent back to front.
fn draw_order(meshes: &[SceneMesh<'_>], camera: glam::Vec3) -> Vec<usize> {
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
    order
}

fn take_scratch<T>(storage: &mut Vec<T>, count: usize) -> Vec<T> {
    let mut records = std::mem::take(storage);
    records.clear();
    records.reserve(count);
    records
}

fn previous_model(
    state: &mut MeshViewState,
    mesh: &SceneMesh<'_>,
    index: u32,
    reset: bool,
) -> Mat4 {
    if !mesh.params.transparent
        && let Some((key, vertices)) = &mesh.mesh.motion
    {
        let previous = state.poses.stage(mesh.id, *key, vertices.clone());
        let Some(buffer) = previous.filter(|old| !reset && old.size() == vertices.size()) else {
            return mesh.world_from_local;
        };
        state.prior_vertices.insert(index, buffer.clone());
    }
    if reset {
        mesh.world_from_local
    } else {
        state
            .models
            .previous(mesh.id)
            .unwrap_or(mesh.world_from_local)
    }
}

/// Instances: opaque groups by (mesh, material); transparent keeps its
/// sorted order and merges only neighbours. Returns the frame's instances
/// and the mesh index of each opaque instance.
fn build_batches(
    state: &mut MeshViewState,
    inputs: BatchInputs<'_, '_>,
) -> (Vec<GpuInstance>, Vec<usize>) {
    let BatchInputs {
        meshes,
        order,
        keys,
        batching,
        guides,
        programs,
        reset_history,
        visibility,
    } = inputs;
    let split = order
        .iter()
        .position(|&i| meshes[i].params.transparent)
        .unwrap_or(order.len());
    let mut instances = take_scratch(&mut state.staging, meshes.len().max(1));
    state.poses.abort();
    state.prior_vertices.clear();
    state.models.begin(meshes.len());
    state.opaque.clear();
    state.transparent.clear();
    let mut opaque_sources = take_scratch(&mut state.sources, split);
    for (range, grouping, transparent) in [
        (0..split, Grouping::ByKey, false),
        (split..order.len(), Grouping::Consecutive, true),
    ] {
        // A custom shader can reuse the exact built-in source and material
        // slot. Keep those draws separate when they must clear guides.
        let group_input: Vec<_> = range
            .clone()
            .map(|k| {
                let mesh = &meshes[order[k]];
                let custom = guides && mesh.shader.is_some();
                // Direct shadow draws take the cast flag from the first member.
                let casts = !transparent && mesh.params.cast_shadows;
                let flags = (u64::from(custom) << 32) | (u64::from(casts) << 33);
                (keys[k].0, keys[k].1 | flags)
            })
            .collect();
        for (members, _) in mesh_groups(&group_input, grouping, batching) {
            let first = members[0] + range.start;
            let start = instances.len() as u32;
            for &member in &members {
                let source = order[member + range.start];
                let mesh = &meshes[source];
                let model = mesh.world_from_local;
                let previous = previous_model(state, mesh, instances.len() as u32, reset_history);
                state.models.record(mesh.id, model);
                instances.push(instance(mesh, model, previous));
                if !transparent {
                    let instance_index = instances.len() as u32 - 1;
                    opaque_sources.push(source);
                    if mesh.params.cast_shadows
                        && let Some(shadows) = &mut state.shadow_base
                    {
                        #[allow(clippy::unwrap_used)] // Invariant: visibility is Some.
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
    state.models.finish(meshes.len());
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
    (instances, opaque_sources)
}

/// The `EngineInstance` of one mesh draw.
fn instance(mesh: &SceneMesh<'_>, model: Mat4, previous: Mat4) -> GpuInstance {
    let [lightmap_flags, lightmap_scale, lightmap_offset] = mesh
        .lightmap
        .as_ref()
        .map_or([0; 3], LightmapBinding::instance_words);
    GpuInstance {
        world_from_local: model.to_cols_array_2d(),
        normal_from_local: model.inverse().transpose().to_cols_array_2d(),
        previous_world_from_local: previous.to_cols_array_2d(),
        params: [
            id_hash(mesh.id),
            lightmap_flags,
            lightmap_scale,
            lightmap_offset,
        ],
    }
}

/// Hi-Z culling inputs: one query per opaque instance, the indirect batch
/// segments and the certified occluders.
fn build_visibility(state: &mut MeshViewState, inputs: CullInputs<'_, '_>) {
    let CullInputs {
        meshes,
        input,
        opaque_sources,
        instances,
        clip_from_world,
        render_size,
    } = inputs;
    if state.scratch.is_none() {
        state
            .opaque_instances
            .extend_from_slice(&instances[..opaque_sources.len()]);
    }
    for &source in opaque_sources {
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
    select_occluders(state, meshes, input, opaque_sources);
}

/// Marked occluders by id within the occluder and triangle budgets.
fn select_occluders(
    state: &mut MeshViewState,
    meshes: &[SceneMesh<'_>],
    input: &[MeshVisibility],
    opaque_sources: &[usize],
) {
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
