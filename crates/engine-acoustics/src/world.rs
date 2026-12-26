//! The two-level acoustic triangle world: per-mesh BVHs (BLAS) plus an instance-level
//! BVH (TLAS), flattened into the `gpu_layout` arrays that the CPU traverses and the
//! GPU tiers upload unchanged.

use crate::bvh;
use crate::edges::EdgeSet;
use crate::math::{self, Aabb};
use crate::planes::PlaneCluster;
use crate::volume::RoomInfo;
use crate::{AcousticMaterial, AcousticsError, MaterialId, ProxyMapping, Result};
use std::sync::atomic::{AtomicU64, Ordering};

mod builder;
mod layout;
mod trace;

pub use builder::AcousticWorldBuilder;
pub use layout::{GpuWorldView, gpu_layout};
pub use trace::Hit;

/// Index of a mesh in a world.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct MeshId(pub u32);
/// Index of an instance in a world.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct InstanceId(pub u32);
/// Whether an instance can move after the build.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mobility {
    /// Fixed at build time.
    Static,
    /// Movable with [`AcousticWorld::set_instance_transform`].
    Dynamic,
}
pub use engine_bvh::math::Affine3;

/// `materials` has length 1 (uniform) or `triangles.len()`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AcousticMesh {
    /// Vertex positions in object space.
    pub positions: Vec<[f32; 3]>,
    /// Vertex indices per triangle.
    pub triangles: Vec<[u32; 3]>,
    /// One material, or one per triangle.
    pub materials: Vec<MaterialId>,
}

/// Triangles with an area below this (m^2, object space) are dropped and counted.
pub const DEGENERATE_AREA_M2: f32 = 1e-10;

/// Build limits (section 5.3). The default is the documented limits; a caller may
/// tighten them, and only root may loosen the defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldLimits {
    /// Triangles per mesh.
    pub max_mesh_triangles: u32,
    /// Triangles over all static instances.
    pub max_static_triangles: u32,
    /// Triangles over all dynamic instances.
    pub max_dynamic_triangles: u32,
    /// Instances.
    pub max_instances: u32,
    /// Dynamic instances.
    pub max_dynamic_instances: u32,
    /// Materials.
    pub max_materials: u32,
    /// Acoustic volumes.
    pub max_volumes: u32,
    /// 2D proxy footprints.
    pub max_proxy_footprints: u32,
    /// Vertices per footprint.
    pub max_footprint_vertices: u32,
    /// Largest absolute coordinate, in metres.
    pub max_coordinate_m: u32,
    /// Work units a build may spend.
    pub build_work_budget: u64,
    /// Plane clusters.
    pub max_plane_clusters: u32,
}
impl Default for WorldLimits {
    fn default() -> Self {
        Self {
            max_mesh_triangles: 262_144,
            max_static_triangles: 524_288,
            max_dynamic_triangles: 65_536,
            max_instances: 16_384,
            max_dynamic_instances: 1_024,
            max_materials: 1_024,
            max_volumes: 4_096,
            max_proxy_footprints: 8_192,
            max_footprint_vertices: 32,
            max_coordinate_m: 100_000,
            build_work_budget: 64_000_000,
            max_plane_clusters: 65_536,
        }
    }
}

/// Size counters of a built world.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct WorldStats {
    /// Triangles over all instances (a mesh instanced twice counts twice).
    pub triangles: u32,
    /// Instances.
    pub instances: u32,
    /// Materials.
    pub materials: u32,
    /// Degenerate triangles dropped while adding meshes.
    pub dropped_degenerate: u32,
    /// Mesh-level plus instance-level nodes.
    pub bvh_nodes: u32,
    /// Coplanar static surface clusters.
    pub plane_clusters: u32,
    /// `[min, max]` in acoustic metres (zero for an empty world).
    pub bounds: [[f32; 3]; 2],
}

pub(crate) fn limit(message: impl Into<String>) -> AcousticsError {
    AcousticsError::new("acoustics.world.limit", message)
}
pub(crate) fn invalid(message: impl Into<String>) -> AcousticsError {
    AcousticsError::new("acoustics.world.invalid", message)
}

#[derive(Clone, Debug)]
pub(crate) struct MeshData {
    pub positions: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
    /// One per kept triangle.
    pub materials: Vec<MaterialId>,
    /// Original triangle index of each kept triangle.
    pub source: Vec<u32>,
    pub bounds: Aabb,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct InstanceData {
    pub mesh: u32,
    pub transform: Affine3,
    pub inverse: Affine3,
    pub mobility: Mobility,
    pub mask: u8,
}

pub(crate) fn validate_transform(
    t: &Affine3,
    local: &Aabb,
    max_coordinate: f32,
) -> Result<Affine3> {
    if t.iter().any(|v| !v.is_finite()) {
        return Err(invalid("transform has a non-finite value"));
    }
    let inverse = math::invert(t).ok_or_else(|| invalid("transform is singular"))?;
    if math::max_abs([t[3], t[7], t[11]]) > max_coordinate {
        return Err(limit(format!(
            "instance translation exceeds the {max_coordinate} m coordinate limit"
        )));
    }
    let world = local.transformed(t);
    if !world.is_empty()
        && (math::max_abs(world.min) > max_coordinate || math::max_abs(world.max) > max_coordinate)
    {
        return Err(limit(format!(
            "instance bounds exceed the {max_coordinate} m coordinate limit"
        )));
    }
    Ok(inverse)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MeshRecord {
    pub node_offset: u32,
    pub triangle_offset: u32,
    pub triangle_count: u32,
    pub bounds: Aabb,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct InstanceRecord {
    pub mesh: u32,
    pub mobility: Mobility,
    pub world_box: Aabb,
}

/// A nearest hit before it is resolved into the public [`Hit`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RawHit {
    pub t: f32,
    pub instance: u32,
    /// Index into `GpuWorldView::triangles`.
    pub triangle: u32,
}

// Build revisions can be pinned and two clones can move different instances
// at the same generation. Distinguish these snapshots for reflection search.
fn next_snapshot() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Built world (structure of arrays). Clone it to give a copy to another thread.
#[derive(Clone, Debug)]
pub struct AcousticWorld {
    pub(crate) snapshot: u64,
    revision: u64,
    dynamic_generation: u64,
    limits: WorldLimits,
    materials: Vec<AcousticMaterial>,
    gpu_materials: Vec<gpu_layout::GpuMaterial>,
    pub(crate) meshes: Vec<MeshRecord>,
    nodes: Vec<gpu_layout::BvhNode>,
    top_nodes: Vec<gpu_layout::BvhNode>,
    top_members: Vec<u32>,
    pub(crate) triangles: Vec<gpu_layout::GpuTriangle>,
    triangle_source: Vec<u32>,
    pub(crate) instances: Vec<gpu_layout::GpuInstance>,
    pub(crate) records: Vec<InstanceRecord>,
    clusters: Vec<PlaneCluster>,
    cluster_offsets: Vec<u32>,
    tri_cluster: Vec<u32>,
    rooms: Vec<RoomInfo>,
    proxy: Option<ProxyMapping>,
    dropped_degenerate: u32,
    /// Diffraction edges and their per-mesh trees.
    pub(crate) edges: EdgeSet,
}

/// Absolute part of the offset a ray takes when it leaves a surface (metres).
/// Shared with the GPU tracer.
pub const RAY_OFFSET_ABS_M: f32 = 1e-4;
/// Relative part of the surface offset (about 32 ulp of `f32`).
pub const RAY_OFFSET_REL: f32 = 4e-6;

/// Offset along the outgoing side's normal for a ray leaving a surface at `p`:
/// `RAY_OFFSET_ABS_M + RAY_OFFSET_REL * max(|p.x|, |p.y|, |p.z|)`.
#[inline]
pub fn ray_offset(p: [f32; 3]) -> f32 {
    RAY_OFFSET_ABS_M + RAY_OFFSET_REL * math::max_abs(p)
}

/// Fixed traversal stack size per tree (see `bvh::MAX_BVH_DEPTH`).
const STACK: usize = 64;

impl AcousticWorld {
    /// Revision number of the build.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Incremented by every `set_instance_transform`; backends compare it to detect
    /// moved dynamic instances without a rebuild.
    pub fn dynamic_generation(&self) -> u64 {
        self.dynamic_generation
    }
    /// The limits the world was built with.
    pub fn limits(&self) -> WorldLimits {
        self.limits
    }
    /// Size counters and current bounds.
    pub fn stats(&self) -> WorldStats {
        let mut bounds = Aabb::EMPTY;
        let mut triangles = 0u64;
        for r in &self.records {
            triangles += u64::from(self.meshes[r.mesh as usize].triangle_count);
            if !r.world_box.is_empty() {
                bounds = bounds.union(&r.world_box);
            }
        }
        WorldStats {
            triangles: triangles.min(u64::from(u32::MAX)) as u32,
            instances: self.instances.len() as u32,
            materials: self.materials.len() as u32,
            dropped_degenerate: self.dropped_degenerate,
            bvh_nodes: (self.nodes.len() + self.top_nodes.len()) as u32,
            plane_clusters: self.clusters.len() as u32,
            bounds: if bounds.is_empty() {
                [[0.0; 3]; 2]
            } else {
                [bounds.min, bounds.max]
            },
        }
    }
    /// All materials, by `MaterialId`.
    pub fn materials(&self) -> &[AcousticMaterial] {
        &self.materials
    }
    /// The material with this id, if any.
    pub fn material(&self, id: MaterialId) -> Option<&AcousticMaterial> {
        self.materials.get(usize::from(id.0))
    }
    /// Number of instances.
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }
    /// Mobility of an instance, if it exists.
    pub fn instance_mobility(&self, id: InstanceId) -> Option<Mobility> {
        self.records.get(id.0 as usize).map(|r| r.mobility)
    }
    /// Ids of all dynamic instances, in order.
    pub fn dynamic_instances(&self) -> impl Iterator<Item = InstanceId> + '_ {
        self.records
            .iter()
            .enumerate()
            .filter(|(_, r)| r.mobility == Mobility::Dynamic)
            .map(|(i, _)| InstanceId(i as u32))
    }
    /// Coplanar static surfaces used by the image-source method.
    pub fn plane_clusters(&self) -> &[PlaneCluster] {
        &self.clusters
    }
    /// Analytic rooms from `VolumeKind::Room` box volumes.
    pub fn rooms(&self) -> &[RoomInfo] {
        &self.rooms
    }
    /// The first room volume containing `p`, if any.
    pub fn room_at(&self, p: [f32; 3]) -> Option<&RoomInfo> {
        self.rooms.iter().find(|r| r.contains(self, p))
    }
    /// The 2D proxy mapping when the world was built with `add_proxy_2d`.
    pub fn proxy(&self) -> Option<&ProxyMapping> {
        self.proxy.as_ref()
    }

    /// Moves a dynamic instance and refits the instance-level BVH. The tree topology
    /// is kept, so large motions only cost traversal efficiency, never correctness.
    ///
    /// # Errors
    /// `acoustics.world.invalid` for a missing or static instance or an unusable transform,
    /// `acoustics.world.limit` when the instance would leave the coordinate limit.
    pub fn set_instance_transform(&mut self, id: InstanceId, t: Affine3) -> Result<()> {
        let Some(record) = self.records.get(id.0 as usize).copied() else {
            return Err(invalid(format!("instance {} does not exist", id.0)));
        };
        if record.mobility != Mobility::Dynamic {
            return Err(invalid(format!(
                "instance {} is static; only dynamic instances move",
                id.0
            )));
        }
        let mesh = self.meshes[record.mesh as usize];
        let inverse = validate_transform(&t, &mesh.bounds, self.limits.max_coordinate_m as f32)?;
        let inst = &mut self.instances[id.0 as usize];
        inst.world_from_object = t;
        inst.object_from_world = inverse;
        self.records[id.0 as usize].world_box = mesh.bounds.transformed(&t);
        let records = &self.records;
        bvh::refit(&mut self.top_nodes, |leaf| {
            records[leaf.left_or_first as usize].world_box
        });
        self.dynamic_generation += 1;
        self.snapshot = next_snapshot();
        Ok(())
    }

    /// Borrowed slices of the flat layouts (conventions in [`gpu_layout`]).
    pub fn gpu_view(&self) -> GpuWorldView<'_> {
        GpuWorldView {
            nodes: &self.nodes,
            top_nodes: &self.top_nodes,
            triangles: &self.triangles,
            instances: &self.instances,
            materials: &self.gpu_materials,
        }
    }
    /// Instances referenced by the instance-level BVH (those with triangles).
    pub fn top_level_instances(&self) -> &[u32] {
        &self.top_members
    }
}
