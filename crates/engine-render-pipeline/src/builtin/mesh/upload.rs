//! GPU uploads of a prepared mesh frame: the instance buffer, the material
//! uniform arena and the material texture bind groups.

use super::{Batch, GpuInstance, MeshRenderer, MeshViewState, SceneMesh, TextureKey};
use crate::context::PipelineLayouts;
use crate::error::{Context, Result};
use crate::indirect::{INDIRECT_UNIFORM_BYTES, IndirectScene, MaterialArena};
use engine_render_wgpu::GpuContext;
use std::collections::{HashMap, HashSet};

/// The frame's GPU resources the bind groups are built from.
pub(super) struct UploadInputs<'a, 'm> {
    pub(super) gpu: &'a GpuContext,
    pub(super) layouts: &'a PipelineLayouts,
    pub(super) meshes: &'a [SceneMesh<'m>],
    pub(super) indirect: Option<&'a IndirectScene>,
}

impl MeshRenderer {
    /// Texture bind groups referenced this frame; others are released.
    pub(super) fn upload_texture_groups(
        &self,
        uploads: &UploadInputs<'_, '_>,
        state: &mut MeshViewState,
        indirect_sources: &HashMap<TextureKey, [Option<usize>; 2]>,
    ) -> Result<()> {
        let mut live = HashSet::new();
        for batch in state.opaque.iter().chain(&state.transparent) {
            live.insert(batch.textures);
            if state.texture_groups.contains_key(&batch.textures) {
                continue;
            }
            let group = self.texture_group(uploads, batch, indirect_sources)?;
            state.texture_groups.insert(batch.textures, group);
        }
        state.texture_groups.retain(|key, _| live.contains(key));
        Ok(())
    }

    /// The material texture group of one batch (maps, plus the indirect
    /// environments, BRDF and lightmap on the native indirect path).
    fn texture_group(
        &self,
        uploads: &UploadInputs<'_, '_>,
        batch: &Batch,
        indirect_sources: &HashMap<TextureKey, [Option<usize>; 2]>,
    ) -> Result<wgpu::BindGroup> {
        let UploadInputs {
            gpu,
            layouts,
            meshes,
            indirect,
        } = *uploads;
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
        Ok(gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("engine material textures"),
            layout,
            entries: &entries,
        }))
    }
}

/// Upload the instances, growing the storage buffer to the next power of two.
pub(super) fn upload_instances(
    uploads: &UploadInputs<'_, '_>,
    state: &mut MeshViewState,
    mut instances: Vec<GpuInstance>,
) {
    let device = &uploads.gpu.device;
    if instances.is_empty() {
        instances.push(GpuInstance::zeroed_instance());
    }
    let bytes: &[u8] = bytemuck::cast_slice(&instances);
    state.upload_stats = Default::default();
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
            layout: &uploads.layouts.instances,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        state.instances = Some((buffer, capacity, group));
        state.previous_upload.clear();
        state.upload_stats.buffers = 1;
    }
    if let Some((buffer, _, _)) = &state.instances {
        let stats = &mut state.upload_stats;
        crate::instance_upload::write_changes(
            &state.previous_upload,
            &instances,
            |offset, data| {
                uploads.gpu.queue.write_buffer(buffer, offset, data);
                stats.bytes += data.len() as u64;
                stats.writes += 1;
            },
        );
        if state.scratch.is_some() {
            // This mirrors queued writes even when a later stage aborts. Motion
            // history instead advances only on scene commit.
            state.staging = std::mem::replace(&mut state.previous_upload, instances);
        }
    }
}

/// Upload the material arena, growing the uniform buffer when it is short.
pub(super) fn upload_materials(
    uploads: &UploadInputs<'_, '_>,
    state: &mut MeshViewState,
    mut material_bytes: Vec<u8>,
    arena: &MaterialArena,
) -> Result<()> {
    let device = &uploads.gpu.device;
    let layouts = uploads.layouts;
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
                resource: binding(super::MATERIAL_BYTES),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: binding(16),
            },
        ];
        let layout = if uploads.indirect.is_some() {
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
        uploads.gpu.queue.write_buffer(buffer, 0, &material_bytes);
    }
    Ok(())
}
