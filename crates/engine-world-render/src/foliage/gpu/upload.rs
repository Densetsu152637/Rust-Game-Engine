//! GPU data of the foliage sets: uploaded meshes and textures (shared by source asset), the
//! per-type uniforms and bind groups, and the per-set wind buffer.
use super::{FEATURE, GpuSet, GpuType, Shared, TypeUniform, WindUniform};
use crate::WorldRenderError;
use engine_core::Result;
use engine_project::content::{Mesh, Texture};
use engine_project::world::foliage::{FoliageRenderItem, FoliageRenderType};
use engine_render_pipeline::{EngineVertex, GpuContext, GpuMesh, GpuTexture};
use glam::Vec3;
use std::collections::HashMap;
use std::sync::Arc;

fn smooth_normals(mesh: &Mesh) -> Vec<[f32; 3]> {
    let mut sums = vec![Vec3::ZERO; mesh.vertices.len()];
    for tri in mesh.indices.as_chunks::<3>().0 {
        let p = |i: u32| {
            mesh.vertices
                .get(i as usize)
                .map(|v| Vec3::from(v.position))
        };
        if let (Some(a), Some(b), Some(c)) = (p(tri[0]), p(tri[1]), p(tri[2])) {
            let n = (b - a).cross(c - a);
            for &i in tri {
                if let Some(s) = sums.get_mut(i as usize) {
                    *s += n;
                }
            }
        }
    }
    sums.into_iter()
        .map(|n| n.normalize_or(Vec3::Y).to_array())
        .collect()
}

fn engine_vertices(mesh: &Mesh) -> Vec<EngineVertex> {
    let normals = if mesh.normals.len() == mesh.vertices.len() {
        mesh.normals.clone()
    } else {
        smooth_normals(mesh)
    };
    mesh.vertices
        .iter()
        .zip(normals)
        .map(|(v, normal)| EngineVertex {
            position: v.position,
            uv: v.uv,
            color: v.color,
            normal,
        })
        .collect()
}

/// Local bounding data of a mesh: (min y, max y, largest vertex distance from the origin).
fn mesh_extent(mesh: &Mesh) -> (f32, f32, f32) {
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;
    let mut radius = 0.0f32;
    for v in &mesh.vertices {
        lo = lo.min(v.position[1]);
        hi = hi.max(v.position[1]);
        radius = radius.max(Vec3::from(v.position).length());
    }
    if lo > hi {
        (0.0, 0.0, 0.0)
    } else {
        (lo, hi, radius)
    }
}

/// The identity of `item`'s source assets and parameters: a change rebuilds its GPU data.
fn signature(item: &FoliageRenderItem) -> Vec<usize> {
    item.types
        .iter()
        .flat_map(|t| {
            t.meshes
                .iter()
                .map(|m| Arc::as_ptr(m) as usize)
                .chain(t.texture.iter().map(|x| Arc::as_ptr(x) as usize))
                .chain(t.impostor.iter().map(|i| Arc::as_ptr(&i.texture) as usize))
                .chain([
                    t.tint[0].to_bits() as usize,
                    t.wind_weight.to_bits() as usize,
                ])
                .chain(t.impostor.iter().map(|i| i.size[0].to_bits() as usize))
                .chain(t.impostor.iter().map(|i| i.size[1].to_bits() as usize))
                .chain([usize::MAX])
        })
        .collect()
}

fn write_wind(gpu: &GpuContext, set: &GpuSet, item: &FoliageRenderItem) {
    let block = item.wind.gpu_block();
    gpu.queue.write_buffer(
        &set.wind_buffer,
        0,
        bytemuck::bytes_of(&WindUniform {
            a: block[0],
            b: block[1],
        }),
    );
}

impl Shared {
    fn mesh(&mut self, gpu: &GpuContext, mesh: &Arc<Mesh>) -> Result<Arc<GpuMesh>> {
        let key = Arc::as_ptr(mesh) as usize;
        if let Some((_, uploaded)) = self.meshes.get(&key) {
            return Ok(uploaded.clone());
        }
        let vertices = engine_vertices(mesh);
        let uploaded = GpuMesh::from_engine_vertices(
            &gpu.device,
            "world.foliage mesh",
            &vertices,
            &mesh.indices,
        )?;
        self.meshes.insert(key, (mesh.clone(), uploaded.clone()));
        Ok(uploaded)
    }

    fn texture(&mut self, gpu: &GpuContext, texture: &Arc<Texture>) -> Result<Arc<GpuTexture>> {
        let key = Arc::as_ptr(texture) as usize;
        if let Some((_, uploaded)) = self.textures.get(&key) {
            return Ok(uploaded.clone());
        }
        let uploaded = GpuTexture::rgba8(
            &gpu.device,
            &gpu.queue,
            "world.foliage texture",
            [texture.width, texture.height],
            &texture.pixels,
        )?;
        self.textures
            .insert(key, (texture.clone(), uploaded.clone()));
        Ok(uploaded)
    }

    fn build_type(&mut self, gpu: &GpuContext, t: &FoliageRenderType) -> Result<GpuType> {
        let (layout, sampler, white) = {
            let p = self
                .prepared
                .as_ref()
                .ok_or(WorldRenderError::not_prepared(FEATURE))?;
            (p.type_layout.clone(), p.sampler.clone(), p.white.clone())
        };
        let mut meshes = Vec::new();
        for m in &t.meshes {
            meshes.push(self.mesh(gpu, m)?);
        }
        let (base, top, mut radius) = t.meshes.first().map_or((0.0, 0.0, 0.0), |m| mesh_extent(m));
        let extent = top - base;
        let albedo = match &t.texture {
            Some(texture) => self.texture(gpu, texture)?,
            None => white,
        };
        let impostor_size = t.impostor.as_ref().map_or([0.0; 2], |i| i.size);
        if t.impostor.is_some() {
            radius = radius.max((impostor_size[0] * 0.5).hypot(impostor_size[1]));
        }
        let uniform = TypeUniform {
            tint: t.tint,
            wind: [
                base,
                if extent > 1e-6 { 1.0 / extent } else { 0.0 },
                t.wind_weight,
                0.0,
            ],
            impostor: [impostor_size[0], impostor_size[1], 0.0, 0.0],
        };
        let make = |label: &str, uniform: &TypeUniform, texture: &GpuTexture| {
            let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: std::mem::size_of::<TypeUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            gpu.queue
                .write_buffer(&buffer, 0, bytemuck::bytes_of(uniform));
            (buffer, texture.view.clone())
        };
        let bind = |buffer: &wgpu::Buffer, view: &wgpu::TextureView| {
            gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("world.foliage type"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                ],
            })
        };
        let (mesh_buffer, mesh_view) = make("world.foliage type", &uniform, &albedo);
        let mesh_bind = bind(&mesh_buffer, &mesh_view);
        let mut buffers = vec![mesh_buffer];
        let billboard_bind = match &t.impostor {
            Some(i) => {
                let texture = self.texture(gpu, &i.texture)?;
                let (buffer, view) = make("world.foliage impostor", &uniform, &texture);
                let bind_group = bind(&buffer, &view);
                buffers.push(buffer);
                Some(bind_group)
            }
            None => None,
        };
        Ok(GpuType {
            meshes,
            mesh_bind,
            billboard_bind,
            radius,
            _buffers: buffers,
        })
    }

    /// Builds the GPU data of every type of `item` and its wind buffer.
    fn build_set(
        &mut self,
        gpu: &GpuContext,
        item: &FoliageRenderItem,
        signature: Vec<usize>,
    ) -> Result<GpuSet> {
        let mut types = Vec::with_capacity(item.types.len());
        for t in &item.types {
            types.push(self.build_type(gpu, t)?);
        }
        let prepared = self
            .prepared
            .as_ref()
            .ok_or(WorldRenderError::not_prepared(FEATURE))?;
        let wind_buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("world.foliage wind"),
            size: std::mem::size_of::<WindUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let wind_bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("world.foliage wind"),
            layout: &prepared.wind_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wind_buffer.as_entire_binding(),
            }],
        });
        Ok(GpuSet {
            signature,
            types,
            wind_buffer,
            wind_bind,
            cells: HashMap::new(),
            trackers: HashMap::new(),
        })
    }

    /// Builds (or rebuilds when the source assets changed) the GPU data of `item` and writes
    /// its wind; returns whether it built.
    pub(super) fn sync_set(&mut self, gpu: &GpuContext, item: &FoliageRenderItem) -> Result<bool> {
        let signature = signature(item);
        match self.sets.get(&item.id) {
            Some(set) if set.signature == signature => {
                write_wind(gpu, set, item);
                Ok(false)
            }
            _ => {
                let set = self.build_set(gpu, item, signature)?;
                write_wind(gpu, &set, item);
                self.sets.insert(item.id.clone(), set);
                Ok(true)
            }
        }
    }
}
