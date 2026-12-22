//! [`RtScene`]: one BLAS per mesh, one TLAS of instances, the shared geometry
//! buffers the WGSL library reads, and incremental updates.

use crate::device::{Core, RtDevice};
use crate::error::{RtError, invalid};
use crate::limits::{RtInstanceDesc, RtMeshData, RtSceneLimits, validate_instance, validate_mesh};
use slots::Slots;
use std::sync::Arc;

mod commit;
mod slots;

/// Handle of a mesh (BLAS) in one [`RtScene`]. Stale handles are rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MeshId {
    index: u32,
    generation: u32,
}

impl MeshId {
    pub(crate) const fn from_raw(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    /// The geometry index (`RtSurface::geometry_index` in WGSL).
    pub fn index(&self) -> u32 {
        self.index
    }
}

/// Handle of an instance in one [`RtScene`]. Stale handles are rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InstanceId {
    index: u32,
    generation: u32,
}

impl InstanceId {
    /// The TLAS slot (`RtHit::instance_index` in WGSL).
    pub fn index(&self) -> u32 {
        self.index
    }
}

/// What one commit did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RtCommitStats {
    /// BLAS (re)built in this commit.
    pub blas_built: u32,
    /// The TLAS was rebuilt (any instance edit, or a BLAS it references changed).
    pub tlas_built: bool,
    /// The shared geometry buffers were reallocated and repacked (mesh added,
    /// removed or resized); otherwise changed meshes were rewritten in place.
    pub geometry_repacked: bool,
    /// Build-input bytes consumed by the builds: 12 per vertex plus 4 per index
    /// of each rebuilt BLAS, plus 64 per TLAS slot when the TLAS was built.
    pub build_input_bytes: u64,
    /// Bytes written to GPU buffers by this commit.
    pub uploaded_bytes: u64,
}

/// Scene totals. wgpu 30 does not expose acceleration-structure memory sizes,
/// so sizes are the buffers this crate allocates and the build inputs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RtSceneStats {
    /// Live meshes, one BLAS each.
    pub blas_count: u32,
    /// Live instances.
    pub instance_count: u32,
    /// Triangles over all meshes (each counted once).
    pub triangle_count: u64,
    /// Triangles over all live instances.
    pub instanced_triangle_count: u64,
    /// Vertices over all meshes (each counted once).
    pub vertex_count: u64,
    /// Bytes of the shared position, normal, index, geometry and instance buffers.
    pub buffer_bytes: u64,
    /// Build-input bytes of every live BLAS (12 per vertex + 4 per index).
    pub blas_input_bytes: u64,
    /// Instance capacity of the TLAS; 0 before the first commit.
    pub tlas_capacity: u32,
    /// Commits performed.
    pub commits: u64,
    /// What the latest commit did.
    pub last_commit: RtCommitStats,
}

struct MeshRecord {
    positions: Vec<[f32; 3]>,
    normals: Option<Vec<[f32; 3]>>,
    indices: Vec<u32>,
    users: u32,
    vertex_offset: u32,
    index_offset: u32,
    data_dirty: bool,
    blas_dirty: bool,
    blas: Option<(wgpu::Blas, wgpu::BlasTriangleGeometrySizeDescriptor)>,
}

impl MeshRecord {
    fn triangles(&self) -> u32 {
        (self.indices.len() / 3) as u32
    }

    fn blas_input_bytes(&self) -> u64 {
        self.positions.len() as u64 * 12 + self.indices.len() as u64 * 4
    }

    fn size_descriptor(&self) -> wgpu::BlasTriangleGeometrySizeDescriptor {
        wgpu::BlasTriangleGeometrySizeDescriptor {
            vertex_format: wgpu::VertexFormat::Float32x3,
            vertex_count: self.positions.len() as u32,
            index_format: Some(wgpu::IndexFormat::Uint32),
            index_count: Some(self.indices.len() as u32),
            flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
        }
    }
}

struct GpuBuffers {
    positions: wgpu::Buffer,
    normals: wgpu::Buffer,
    indices: wgpu::Buffer,
    geometries: wgpu::Buffer,
    bytes: u64,
}

/// A ray-traceable scene on one [`RtDevice`].
///
/// Edits are validated immediately and applied on the GPU by
/// [`RtScene::commit`] (or [`RtScene::record_commit`] into the renderer's
/// encoder): a changed mesh rebuilds only its BLAS; any instance edit, or a
/// rebuilt BLAS, rebuilds the TLAS (wgpu 30 has no TLAS refit).
#[must_use]
pub struct RtScene {
    core: Arc<Core>,
    limits: RtSceneLimits,
    meshes: Slots<MeshRecord>,
    instances: Slots<RtInstanceDesc>,
    total_triangles: u64,
    total_vertices: u64,
    layout_dirty: bool,
    instances_dirty: bool,
    tlas_dirty: bool,
    buffers: Option<GpuBuffers>,
    instance_buffer: Option<(wgpu::Buffer, u32)>,
    tlas: Option<(wgpu::Tlas, u32)>,
    bind_group: Option<wgpu::BindGroup>,
    bind_group_generation: u64,
    commits: u64,
    last_commit: RtCommitStats,
}

impl RtScene {
    /// An empty scene. `limits` must fit the device ([`RtSceneLimits::for_device`]).
    ///
    /// # Errors
    ///
    /// [`RtError::Unavailable`](crate::RtError::Unavailable) after a recorded GPU
    /// failure; [`RtError::Invalid`](crate::RtError::Invalid) when `limits` do not
    /// fit the device.
    pub fn new(rt: &RtDevice, limits: RtSceneLimits) -> Result<Self, RtError> {
        rt.core().ensure_usable()?;
        Self::with_core(rt.core().clone(), limits)
    }

    pub(crate) fn with_core(core: Arc<Core>, limits: RtSceneLimits) -> Result<Self, RtError> {
        limits.check_device(&core.limits)?;
        Ok(Self {
            core,
            limits,
            meshes: Slots::default(),
            instances: Slots::default(),
            total_triangles: 0,
            total_vertices: 0,
            layout_dirty: true,
            instances_dirty: true,
            tlas_dirty: true,
            buffers: None,
            instance_buffer: None,
            tlas: None,
            bind_group: None,
            bind_group_generation: 0,
            commits: 0,
            last_commit: RtCommitStats::default(),
        })
    }

    /// The limits every edit is checked against.
    pub fn limits(&self) -> &RtSceneLimits {
        &self.limits
    }

    fn check_totals(&self, add_triangles: u64, add_vertices: u64) -> Result<(), RtError> {
        let triangles = self.total_triangles + add_triangles;
        if triangles > u64::from(self.limits.max_total_triangles) {
            return Err(invalid(format!(
                "scene would hold {triangles} triangles; the limit is {}",
                self.limits.max_total_triangles
            )));
        }
        let vertices = self.total_vertices + add_vertices;
        if vertices > u64::from(self.limits.max_total_vertices) {
            return Err(invalid(format!(
                "scene would hold {vertices} vertices; the limit is {}",
                self.limits.max_total_vertices
            )));
        }
        Ok(())
    }

    fn record(mesh: &RtMeshData<'_>) -> MeshRecord {
        MeshRecord {
            positions: mesh.positions.to_vec(),
            normals: mesh.normals.map(<[[f32; 3]]>::to_vec),
            indices: mesh.indices.to_u32(),
            users: 0,
            vertex_offset: 0,
            index_offset: 0,
            data_dirty: true,
            blas_dirty: true,
            blas: None,
        }
    }

    /// Adds a mesh; its BLAS is built by the next commit.
    ///
    /// # Errors
    ///
    /// [`RtError::Invalid`](crate::RtError::Invalid) when the mesh is malformed or
    /// a scene limit would be exceeded.
    pub fn add_mesh(&mut self, mesh: &RtMeshData<'_>) -> Result<MeshId, RtError> {
        let triangles = validate_mesh(mesh, &self.limits)?;
        if self.meshes.live >= self.limits.max_meshes {
            return Err(invalid(format!(
                "scene already holds {} meshes (the limit)",
                self.limits.max_meshes
            )));
        }
        self.check_totals(u64::from(triangles), mesh.positions.len() as u64)?;
        self.total_triangles += u64::from(triangles);
        self.total_vertices += mesh.positions.len() as u64;
        let (index, generation) = self.meshes.insert(Self::record(mesh));
        self.layout_dirty = true;
        Ok(MeshId::from_raw(index, generation))
    }

    /// Replaces a mesh's geometry; the next commit rebuilds its BLAS (in place
    /// when vertex and index counts are unchanged) and the TLAS.
    ///
    /// # Errors
    ///
    /// [`RtError::Invalid`](crate::RtError::Invalid) when the mesh is malformed,
    /// `id` is unknown or a scene total would be exceeded.
    pub fn update_mesh(&mut self, id: MeshId, mesh: &RtMeshData<'_>) -> Result<(), RtError> {
        let triangles = validate_mesh(mesh, &self.limits)?;
        let record = self
            .meshes
            .get_mut(id.index, id.generation)
            .ok_or_else(|| invalid(format!("unknown or removed mesh {id:?}")))?;
        let (old_triangles, old_vertices) =
            (u64::from(record.triangles()), record.positions.len() as u64);
        let same_layout = record.positions.len() == mesh.positions.len()
            && record.indices.len() == mesh.indices.len()
            && record.normals.is_some() == mesh.normals.is_some();
        let new_triangles = self.total_triangles - old_triangles + u64::from(triangles);
        let new_vertices = self.total_vertices - old_vertices + mesh.positions.len() as u64;
        if new_triangles > u64::from(self.limits.max_total_triangles)
            || new_vertices > u64::from(self.limits.max_total_vertices)
        {
            return Err(invalid(format!(
                "scene would hold {new_triangles} triangles and {new_vertices} vertices; the \
                 limits are {} and {}",
                self.limits.max_total_triangles, self.limits.max_total_vertices
            )));
        }
        let fresh = Self::record(mesh);
        record.positions = fresh.positions;
        record.normals = fresh.normals;
        record.indices = fresh.indices;
        record.data_dirty = true;
        record.blas_dirty = true;
        self.total_triangles = new_triangles;
        self.total_vertices = new_vertices;
        if !same_layout {
            self.layout_dirty = true;
        }
        self.tlas_dirty = true;
        Ok(())
    }

    /// Removes a mesh that no instance uses.
    ///
    /// # Errors
    ///
    /// [`RtError::Invalid`](crate::RtError::Invalid) when `id` is unknown or
    /// instances still use the mesh.
    pub fn remove_mesh(&mut self, id: MeshId) -> Result<(), RtError> {
        let record = self
            .meshes
            .get(id.index, id.generation)
            .ok_or_else(|| invalid(format!("unknown or removed mesh {id:?}")))?;
        if record.users > 0 {
            return Err(invalid(format!(
                "mesh {id:?} is used by {} instances",
                record.users
            )));
        }
        let record = self
            .meshes
            .remove(id.index, id.generation)
            .ok_or_else(|| invalid(format!("unknown or removed mesh {id:?}")))?;
        self.total_triangles -= u64::from(record.triangles());
        self.total_vertices -= record.positions.len() as u64;
        self.layout_dirty = true;
        Ok(())
    }

    fn mesh_record_mut(&mut self, mesh: MeshId) -> Result<&mut MeshRecord, RtError> {
        self.meshes
            .get_mut(mesh.index, mesh.generation)
            .ok_or_else(|| {
                invalid(format!(
                    "instance refers to unknown or removed mesh {mesh:?}"
                ))
            })
    }

    /// Adds an instance; the next commit rebuilds the TLAS.
    ///
    /// # Errors
    ///
    /// [`RtError::Invalid`](crate::RtError::Invalid) when the description is
    /// invalid, its mesh is unknown or the instance limit is reached.
    pub fn add_instance(&mut self, desc: &RtInstanceDesc) -> Result<InstanceId, RtError> {
        validate_instance(desc)?;
        if self.instances.live >= self.limits.max_instances {
            return Err(invalid(format!(
                "scene already holds {} instances (the limit)",
                self.limits.max_instances
            )));
        }
        self.mesh_record_mut(desc.mesh)?.users += 1;
        let (index, generation) = self.instances.insert(*desc);
        self.instances_dirty = true;
        self.tlas_dirty = true;
        Ok(InstanceId { index, generation })
    }

    /// Replaces an instance's description (mesh, transform, mask, ids).
    ///
    /// # Errors
    ///
    /// [`RtError::Invalid`](crate::RtError::Invalid) when the description is
    /// invalid or `id` or its mesh is unknown.
    pub fn set_instance(&mut self, id: InstanceId, desc: &RtInstanceDesc) -> Result<(), RtError> {
        validate_instance(desc)?;
        let old = *self
            .instances
            .get(id.index, id.generation)
            .ok_or_else(|| invalid(format!("unknown or removed instance {id:?}")))?;
        if old.mesh != desc.mesh {
            self.mesh_record_mut(desc.mesh)?.users += 1;
            if let Some(previous) = self.meshes.get_mut(old.mesh.index, old.mesh.generation) {
                previous.users -= 1;
            }
        }
        *self
            .instances
            .get_mut(id.index, id.generation)
            .ok_or_else(|| invalid(format!("unknown or removed instance {id:?}")))? = *desc;
        self.instances_dirty = true;
        self.tlas_dirty = true;
        Ok(())
    }

    /// Moves an instance; the next commit rebuilds the TLAS only.
    ///
    /// # Errors
    ///
    /// [`RtError::Invalid`](crate::RtError::Invalid) when `id` is unknown or the
    /// transform is not finite and invertible.
    pub fn set_instance_transform(
        &mut self,
        id: InstanceId,
        transform: [f32; 12],
    ) -> Result<(), RtError> {
        let desc = *self
            .instances
            .get(id.index, id.generation)
            .ok_or_else(|| invalid(format!("unknown or removed instance {id:?}")))?;
        self.set_instance(id, &RtInstanceDesc { transform, ..desc })
    }

    /// Removes an instance; the next commit rebuilds the TLAS.
    ///
    /// # Errors
    ///
    /// [`RtError::Invalid`](crate::RtError::Invalid) when `id` is unknown or already removed.
    pub fn remove_instance(&mut self, id: InstanceId) -> Result<(), RtError> {
        let desc = self
            .instances
            .remove(id.index, id.generation)
            .ok_or_else(|| invalid(format!("unknown or removed instance {id:?}")))?;
        if let Some(mesh) = self.meshes.get_mut(desc.mesh.index, desc.mesh.generation) {
            mesh.users -= 1;
        }
        self.instances_dirty = true;
        self.tlas_dirty = true;
        Ok(())
    }

    /// The description of `id`, or `None` once it is removed.
    pub fn instance(&self, id: InstanceId) -> Option<&RtInstanceDesc> {
        self.instances.get(id.index, id.generation)
    }

    /// `true` when edits are waiting for a commit.
    pub fn is_dirty(&self) -> bool {
        self.layout_dirty
            || self.instances_dirty
            || self.tlas_dirty
            || self
                .meshes
                .iter()
                .any(|(_, m)| m.blas_dirty || m.data_dirty)
    }

    /// The scene bind group (layout [`RtDevice::scene_bind_group_layout`]), or
    /// `None` before the first commit.
    pub fn bind_group(&self) -> Option<&wgpu::BindGroup> {
        self.bind_group.as_ref()
    }

    /// Increments whenever [`Self::bind_group`] is replaced (buffers or TLAS
    /// reallocated), so passes caching it know to refresh.
    pub fn bind_group_generation(&self) -> u64 {
        self.bind_group_generation
    }

    pub(crate) fn committed_bind_group(&self) -> Result<&wgpu::BindGroup, RtError> {
        if self.is_dirty() {
            return Err(invalid(
                "the scene has uncommitted edits; call commit first",
            ));
        }
        self.bind_group
            .as_ref()
            .ok_or_else(|| invalid("the scene was never committed"))
    }

    pub(crate) fn is_from(&self, core: &Arc<Core>) -> bool {
        Arc::ptr_eq(&self.core, core)
    }

    /// Current scene totals.
    pub fn stats(&self) -> RtSceneStats {
        let instanced = self
            .instances
            .iter()
            .filter_map(|(_, d)| self.meshes.get(d.mesh.index, d.mesh.generation))
            .map(|m| u64::from(m.triangles()))
            .sum();
        RtSceneStats {
            blas_count: self.meshes.live,
            instance_count: self.instances.live,
            triangle_count: self.total_triangles,
            instanced_triangle_count: instanced,
            vertex_count: self.total_vertices,
            buffer_bytes: self.buffers.as_ref().map_or(0, |b| b.bytes)
                + self
                    .instance_buffer
                    .as_ref()
                    .map_or(0, |(_, cap)| u64::from(*cap) * 16),
            blas_input_bytes: self.meshes.iter().map(|(_, m)| m.blas_input_bytes()).sum(),
            tlas_capacity: self.tlas.as_ref().map_or(0, |(_, cap)| *cap),
            commits: self.commits,
            last_commit: self.last_commit,
        }
    }
}
