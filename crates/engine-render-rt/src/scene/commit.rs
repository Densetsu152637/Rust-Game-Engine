//! Applying pending edits on the GPU: uploads, BLAS and TLAS builds and the
//! scene bind group.

use super::{GpuBuffers, MeshRecord, RtCommitStats, RtScene};
use crate::error::{RtError, invalid};
use crate::layout::{GEOMETRY_HAS_NORMALS, GpuGeometryData, GpuInstanceData};
use wgpu::util::DeviceExt;

impl RtScene {
    /// Applies pending edits: uploads, BLAS builds and the TLAS build, submitted
    /// and checked in a validation scope. Does not wait for the GPU.
    ///
    /// # Errors
    ///
    /// [`RtError::Unavailable`](crate::RtError::Unavailable) after a recorded GPU
    /// failure; [`RtError::Gpu`](crate::RtError::Gpu) on a GPU validation error,
    /// which also marks the device unusable.
    pub fn commit(&mut self) -> Result<RtCommitStats, RtError> {
        self.core.ensure_usable()?;
        let scope = self
            .core
            .device
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let mut encoder =
            self.core
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("engine-render-rt scene commit"),
                });
        let stats = self.record_commit(&mut encoder);
        self.core.queue.submit(Some(encoder.finish()));
        if let Some(e) = pollster::block_on(scope.pop()) {
            return Err(self
                .core
                .failed(format!("GPU validation error during the scene commit: {e}")));
        }
        stats
    }

    /// Like [`Self::commit`], but records the builds into the caller's encoder
    /// (buffer writes go through the queue and land before that submission).
    /// The caller owns GPU error handling for the submission.
    ///
    /// # Errors
    ///
    /// [`RtError::Unavailable`](crate::RtError::Unavailable) after a recorded GPU failure.
    pub fn record_commit(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<RtCommitStats, RtError> {
        self.core.ensure_usable()?;
        let mut stats = RtCommitStats::default();
        let mut rebind = false;

        // 1. Shared geometry buffers.
        if self.layout_dirty || self.buffers.is_none() {
            stats.uploaded_bytes += self.repack();
            stats.geometry_repacked = true;
            rebind = true;
            self.layout_dirty = false;
        } else {
            stats.uploaded_bytes += self.upload_changed_meshes();
        }
        for slot in &mut self.meshes.slots {
            if let Some(mesh) = &mut slot.value {
                mesh.data_dirty = false;
            }
        }

        // 2. BLAS objects for changed meshes.
        let built = self.prepare_blas(&mut stats.build_input_bytes);
        stats.blas_built = built.len() as u32;
        if !built.is_empty() {
            self.tlas_dirty = true;
        }

        // 3. Instance records, indexed by TLAS slot.
        let slots = self.instances.len().max(1);
        let capacity = slots.next_power_of_two();
        rebind |= self.write_instances(capacity, &mut stats.uploaded_bytes);

        // 4. TLAS (recreated when it must grow).
        rebind |= self.fill_tlas(slots, capacity, &mut stats.build_input_bytes);

        // 5. Builds.
        stats.tlas_built = self.encode_builds(encoder, &built)?;
        self.tlas_dirty = false;

        // 6. Bind group.
        if rebind || self.bind_group.is_none() {
            self.bind_group = self.create_bind_group();
            self.bind_group_generation += 1;
        }
        self.commits += 1;
        self.last_commit = stats;
        Ok(stats)
    }

    /// Rewrites the changed meshes in place (their layout is unchanged).
    /// Returns the uploaded byte count.
    fn upload_changed_meshes(&self) -> u64 {
        let mut uploaded = 0;
        if let Some(buffers) = &self.buffers {
            for (_, mesh) in self.meshes.iter().filter(|(_, m)| m.data_dirty) {
                let positions = bytemuck::cast_slice(&mesh.positions);
                let at = u64::from(mesh.vertex_offset) * 12;
                self.core
                    .queue
                    .write_buffer(&buffers.positions, at, positions);
                if let Some(normals) = &mesh.normals {
                    self.core.queue.write_buffer(
                        &buffers.normals,
                        at,
                        bytemuck::cast_slice(normals),
                    );
                    uploaded += positions.len() as u64;
                }
                let indices = bytemuck::cast_slice(&mesh.indices);
                self.core.queue.write_buffer(
                    &buffers.indices,
                    u64::from(mesh.index_offset) * 4,
                    indices,
                );
                uploaded += (positions.len() + indices.len()) as u64;
            }
        }
        uploaded
    }

    /// Creates the BLAS objects of changed meshes (reused when the size is
    /// unchanged). Returns the slots to build and adds their input bytes.
    fn prepare_blas(&mut self, build_input_bytes: &mut u64) -> Vec<u32> {
        let mut built: Vec<u32> = Vec::new();
        for (index, slot) in self.meshes.slots.iter_mut().enumerate() {
            let Some(mesh) = &mut slot.value else {
                continue;
            };
            if !mesh.blas_dirty {
                continue;
            }
            let size = mesh.size_descriptor();
            let reuse = matches!(&mesh.blas, Some((_, old)) if *old == size);
            if !reuse {
                let blas = self.core.device.create_blas(
                    &wgpu::CreateBlasDescriptor {
                        label: Some("engine-render-rt mesh BLAS"),
                        flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                        update_mode: wgpu::AccelerationStructureUpdateMode::Build,
                    },
                    wgpu::BlasGeometrySizeDescriptors::Triangles {
                        descriptors: vec![size.clone()],
                    },
                );
                mesh.blas = Some((blas, size));
            }
            mesh.blas_dirty = false;
            *build_input_bytes += mesh.blas_input_bytes();
            built.push(index as u32);
        }
        built
    }

    /// Writes the instance records, indexed by TLAS slot, when they changed.
    /// Returns `true` when the buffer was reallocated.
    fn write_instances(&mut self, capacity: u32, uploaded_bytes: &mut u64) -> bool {
        let mut reallocated = false;
        if self.instances_dirty || self.instance_buffer.is_none() {
            let mut records = vec![GpuInstanceData::default(); capacity as usize];
            for (index, desc) in self.instances.iter() {
                records[index as usize] = GpuInstanceData {
                    geometry: desc.mesh.index,
                    material: desc.material_index,
                    custom_index: desc.custom_index,
                    flags: 0,
                };
            }
            let bytes: &[u8] = bytemuck::cast_slice(&records);
            match &self.instance_buffer {
                Some((buffer, cap)) if *cap == capacity => {
                    self.core.queue.write_buffer(buffer, 0, bytes);
                }
                _ => {
                    let buffer =
                        self.core
                            .device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("engine-render-rt instances"),
                                contents: bytes,
                                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                            });
                    self.instance_buffer = Some((buffer, capacity));
                    reallocated = true;
                }
            }
            *uploaded_bytes += bytes.len() as u64;
            self.instances_dirty = false;
        }
        reallocated
    }

    /// Recreates the TLAS when it must grow and fills its entries when it is
    /// dirty. Returns `true` when it was recreated.
    fn fill_tlas(&mut self, slots: u32, capacity: u32, build_input_bytes: &mut u64) -> bool {
        let mut recreated = false;
        if self.tlas.as_ref().is_none_or(|(_, cap)| *cap < slots) {
            let tlas = self.core.device.create_tlas(&wgpu::CreateTlasDescriptor {
                label: Some("engine-render-rt TLAS"),
                max_instances: capacity,
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            });
            self.tlas = Some((tlas, capacity));
            self.tlas_dirty = true;
            recreated = true;
        }
        if self.tlas_dirty
            && let Some((tlas, tlas_capacity)) = self.tlas.as_mut()
        {
            for i in 0..*tlas_capacity {
                let entry = self.instances.slots.get(i as usize).and_then(|slot| {
                    let desc = slot.value.as_ref()?;
                    let mesh = self.meshes.get(desc.mesh.index, desc.mesh.generation)?;
                    let (blas, _) = mesh.blas.as_ref()?;
                    Some(wgpu::TlasInstance::new(
                        blas,
                        desc.transform,
                        desc.custom_index,
                        desc.mask,
                    ))
                });
                tlas[i as usize] = entry;
            }
            *build_input_bytes += u64::from(*tlas_capacity) * 64;
        }
        recreated
    }

    /// Records the acceleration-structure builds of the `built` meshes and of a
    /// dirty TLAS. Returns `true` when the TLAS build was recorded.
    fn encode_builds(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        built: &[u32],
    ) -> Result<bool, RtError> {
        let Some(buffers) = &self.buffers else {
            return Err(invalid("the scene was never committed"));
        };
        let sizes: Vec<(
            &wgpu::Blas,
            &wgpu::BlasTriangleGeometrySizeDescriptor,
            &MeshRecord,
        )> = built
            .iter()
            .filter_map(|&i| {
                let mesh = self.meshes.slots[i as usize].value.as_ref()?;
                let (blas, size) = mesh.blas.as_ref()?;
                Some((blas, size, mesh))
            })
            .collect();
        let entries: Vec<wgpu::BlasBuildEntry<'_>> = sizes
            .iter()
            .map(|(blas, size, mesh)| wgpu::BlasBuildEntry {
                blas,
                geometry: wgpu::BlasGeometries::TriangleGeometries(vec![
                    wgpu::BlasTriangleGeometry {
                        size,
                        vertex_buffer: &buffers.positions,
                        first_vertex: mesh.vertex_offset,
                        vertex_stride: 12,
                        index_buffer: Some(&buffers.indices),
                        first_index: Some(mesh.index_offset),
                        transform_buffer: None,
                        transform_buffer_offset: None,
                    },
                ]),
            })
            .collect();
        if !entries.is_empty() || self.tlas_dirty {
            let tlas = self
                .tlas
                .as_ref()
                .map(|(t, _)| t)
                .filter(|_| self.tlas_dirty);
            encoder.build_acceleration_structures(entries.iter(), tlas);
            return Ok(self.tlas_dirty);
        }
        Ok(false)
    }

    /// Reallocates the shared buffers and assigns every live mesh its offsets.
    /// Returns the uploaded byte count.
    fn repack(&mut self) -> u64 {
        let mut positions: Vec<[f32; 3]> = Vec::with_capacity(self.total_vertices as usize);
        let mut normals: Vec<[f32; 3]> = Vec::with_capacity(self.total_vertices as usize);
        let mut indices: Vec<u32> = Vec::with_capacity(self.total_triangles as usize * 3);
        let mut geometries = vec![GpuGeometryData::default(); self.meshes.len().max(1) as usize];
        for (index, slot) in self.meshes.slots.iter_mut().enumerate() {
            let Some(mesh) = &mut slot.value else {
                continue;
            };
            mesh.vertex_offset = positions.len() as u32;
            mesh.index_offset = indices.len() as u32;
            positions.extend_from_slice(&mesh.positions);
            match &mesh.normals {
                Some(n) => normals.extend_from_slice(n),
                None => normals.extend(std::iter::repeat_n([0.0; 3], mesh.positions.len())),
            }
            indices.extend_from_slice(&mesh.indices);
            geometries[index] = GpuGeometryData {
                vertex_offset: mesh.vertex_offset,
                index_offset: mesh.index_offset,
                triangle_count: mesh.triangles(),
                flags: if mesh.normals.is_some() {
                    GEOMETRY_HAS_NORMALS
                } else {
                    0
                },
            };
            // New offsets: the BLAS must be rebuilt from the new buffer
            // positions only if its data changed; AS data is self-contained.
        }
        let device = &self.core.device;
        let make = |label: &str, bytes: &[u8], blas_input: bool| {
            // Zero-length bindings are invalid; pad to 16 bytes.
            let padded;
            let contents = if bytes.is_empty() {
                padded = [0u8; 16];
                &padded[..]
            } else {
                bytes
            };
            let mut usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
            if blas_input {
                usage |= wgpu::BufferUsages::BLAS_INPUT;
            }
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let p: &[u8] = bytemuck::cast_slice(&positions);
        let n: &[u8] = bytemuck::cast_slice(&normals);
        let i: &[u8] = bytemuck::cast_slice(&indices);
        let g: &[u8] = bytemuck::cast_slice(&geometries);
        let bytes = (p.len() + n.len() + i.len() + g.len()) as u64;
        self.buffers = Some(GpuBuffers {
            positions: make("engine-render-rt positions", p, true),
            normals: make("engine-render-rt normals", n, false),
            indices: make("engine-render-rt indices", i, true),
            geometries: make("engine-render-rt geometries", g, false),
            bytes,
        });
        bytes
    }

    fn create_bind_group(&self) -> Option<wgpu::BindGroup> {
        let buffers = self.buffers.as_ref()?;
        let (instances, _) = self.instance_buffer.as_ref()?;
        let (tlas, _) = self.tlas.as_ref()?;
        fn entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        let group = self
            .core
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("engine-render-rt scene"),
                layout: &self.core.scene_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: tlas.as_binding(),
                    },
                    entry(1, instances),
                    entry(2, &buffers.geometries),
                    entry(3, &buffers.indices),
                    entry(4, &buffers.positions),
                    entry(5, &buffers.normals),
                ],
            });
        Some(group)
    }
}
