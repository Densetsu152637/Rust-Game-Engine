//! The two-level acoustic triangle world: per-mesh BVHs (BLAS) plus an instance-level
//! BVH (TLAS), flattened into the `gpu_layout` arrays that the CPU traverses and the
//! GPU tiers upload unchanged.

use crate::bvh::{self, BuildError};
use crate::edges::EdgeSet;
use crate::math::{self, Aabb, Vec3};
use crate::planes::{self, PlaneCluster};
use crate::volume::{RoomInfo, RoomSeed};
use crate::{AcousticMaterial, AcousticsError, MaterialId, ProxyMapping, Result};
use std::sync::atomic::{AtomicU64, Ordering};

mod layout;
mod trace;

pub use layout::{GpuWorldView, gpu_layout};
pub use trace::Hit;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct MeshId(pub u32);
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct InstanceId(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mobility {
    Static,
    Dynamic,
}
/// Row-major 3x4 affine transform, the layout of `wgpu::TlasInstance::transform`.
pub type Affine3 = [f32; 12];

/// `materials` has length 1 (uniform) or `triangles.len()`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AcousticMesh {
    pub positions: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
    pub materials: Vec<MaterialId>,
}

/// Triangles with an area below this (m^2, object space) are dropped and counted.
pub const DEGENERATE_AREA_M2: f32 = 1e-10;

/// Build limits (section 5.3). The default is the documented limits; a caller may
/// tighten them, and only root may loosen the defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldLimits {
    pub max_mesh_triangles: u32,
    pub max_static_triangles: u32,
    pub max_dynamic_triangles: u32,
    pub max_instances: u32,
    pub max_dynamic_instances: u32,
    pub max_materials: u32,
    pub max_volumes: u32,
    pub max_proxy_footprints: u32,
    pub max_footprint_vertices: u32,
    pub max_coordinate_m: u32,
    pub build_work_budget: u64,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct WorldStats {
    /// Triangles over all instances (a mesh instanced twice counts twice).
    pub triangles: u32,
    pub instances: u32,
    pub materials: u32,
    pub dropped_degenerate: u32,
    /// Mesh-level plus instance-level nodes.
    pub bvh_nodes: u32,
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

static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

/// Validating builder. Every `add_*` call checks its input and the limits before it
/// changes anything, so a rejected call leaves the builder as it was. Materials
/// must be added before the meshes, volumes and footprints that use them.
#[derive(Clone, Debug)]
pub struct AcousticWorldBuilder {
    limits: WorldLimits,
    revision: Option<u64>,
    pub(crate) materials: Vec<AcousticMaterial>,
    pub(crate) meshes: Vec<MeshData>,
    pub(crate) instances: Vec<InstanceData>,
    pub(crate) rooms: Vec<RoomSeed>,
    pub(crate) proxy: Option<ProxyMapping>,
    pub(crate) volumes: u32,
    dropped_degenerate: u32,
    static_triangles: u64,
    dynamic_triangles: u64,
    dynamic_instances: u32,
}
impl AcousticWorldBuilder {
    pub fn new(limits: WorldLimits) -> Self {
        Self {
            limits,
            revision: None,
            materials: Vec::new(),
            meshes: Vec::new(),
            instances: Vec::new(),
            rooms: Vec::new(),
            proxy: None,
            volumes: 0,
            dropped_degenerate: 0,
            static_triangles: 0,
            dynamic_triangles: 0,
            dynamic_instances: 0,
        }
    }
    pub fn limits(&self) -> WorldLimits {
        self.limits
    }
    /// Pins the revision of the built world (for reproducible pipelines that count
    /// rebuilds themselves). Without it, `build` takes the next value of a
    /// process-wide counter, so every build has a new, larger revision.
    pub fn with_revision(mut self, revision: u64) -> Self {
        self.revision = Some(revision);
        self
    }

    pub fn add_material(&mut self, m: AcousticMaterial) -> Result<MaterialId> {
        m.validate()?;
        let max = self.limits.max_materials.min(65_536) as usize;
        if self.materials.len() >= max {
            return Err(limit(format!("a world holds at most {max} materials")));
        }
        self.materials.push(m);
        Ok(MaterialId((self.materials.len() - 1) as u16))
    }

    pub(crate) fn check_material(&self, id: MaterialId) -> Result<()> {
        if usize::from(id.0) < self.materials.len() {
            Ok(())
        } else {
            Err(AcousticsError::new(
                "acoustics.material.invalid",
                format!("material {} has not been added", id.0),
            ))
        }
    }
    pub(crate) fn check_coordinate(&self, p: Vec3, what: &str) -> Result<()> {
        let max = self.limits.max_coordinate_m as f32;
        if !math::finite3(p) {
            return Err(invalid(format!("{what} has a non-finite coordinate")));
        }
        if math::max_abs(p) > max {
            return Err(limit(format!(
                "{what} exceeds the {max} m coordinate limit"
            )));
        }
        Ok(())
    }

    /// Validates a mesh and drops degenerate triangles (counted in
    /// `WorldStats::dropped_degenerate`).
    pub fn add_mesh(&mut self, mesh: AcousticMesh) -> Result<MeshId> {
        let (data, dropped) = self.validate_mesh(mesh)?;
        Ok(self.push_mesh(data, dropped))
    }
    pub(crate) fn push_mesh(&mut self, data: MeshData, dropped: u32) -> MeshId {
        self.dropped_degenerate += dropped;
        self.meshes.push(data);
        MeshId((self.meshes.len() - 1) as u32)
    }

    pub(crate) fn validate_mesh(&self, mesh: AcousticMesh) -> Result<(MeshData, u32)> {
        if mesh.triangles.len() as u64 > u64::from(self.limits.max_mesh_triangles) {
            return Err(limit(format!(
                "mesh has {} triangles; the limit is {}",
                mesh.triangles.len(),
                self.limits.max_mesh_triangles
            )));
        }
        if mesh.positions.len() >= u32::MAX as usize {
            return Err(limit("mesh has too many positions"));
        }
        if mesh.materials.len() != 1 && mesh.materials.len() != mesh.triangles.len() {
            return Err(invalid(
                "mesh materials must have length 1 or one per triangle",
            ));
        }
        for &m in &mesh.materials {
            self.check_material(m)?;
        }
        for &p in &mesh.positions {
            self.check_coordinate(p, "mesh position")?;
        }
        let mut kept = MeshData {
            positions: Vec::new(),
            triangles: Vec::with_capacity(mesh.triangles.len()),
            materials: Vec::with_capacity(mesh.triangles.len()),
            source: Vec::with_capacity(mesh.triangles.len()),
            bounds: Aabb::EMPTY,
        };
        let mut dropped = 0u32;
        for (i, tri) in mesh.triangles.iter().enumerate() {
            if tri.iter().any(|&v| v as usize >= mesh.positions.len()) {
                return Err(invalid(format!("triangle {i} indexes a missing position")));
            }
            let [a, b, c] = tri.map(|v| mesh.positions[v as usize]);
            let area = 0.5 * math::length(math::cross(math::sub(b, a), math::sub(c, a)));
            if area.is_nan() || area < DEGENERATE_AREA_M2 {
                dropped += 1;
                continue;
            }
            for p in [a, b, c] {
                kept.bounds.grow(p);
            }
            kept.triangles.push(*tri);
            kept.materials.push(if mesh.materials.len() == 1 {
                mesh.materials[0]
            } else {
                mesh.materials[i]
            });
            kept.source.push(i as u32);
        }
        kept.positions = mesh.positions;
        Ok((kept, dropped))
    }

    pub fn add_instance(
        &mut self,
        mesh: MeshId,
        transform: Affine3,
        mobility: Mobility,
        mask: u8,
    ) -> Result<InstanceId> {
        let data = self.validate_instance(mesh, transform, mobility, mask)?;
        Ok(self.push_instance(data))
    }

    pub(crate) fn validate_instance(
        &self,
        mesh: MeshId,
        transform: Affine3,
        mobility: Mobility,
        mask: u8,
    ) -> Result<InstanceData> {
        let Some(m) = self.meshes.get(mesh.0 as usize) else {
            return Err(invalid(format!("mesh {} does not exist", mesh.0)));
        };
        self.check_instance_room(1, m.triangles.len() as u64, mobility)?;
        let inverse =
            validate_transform(&transform, &m.bounds, self.limits.max_coordinate_m as f32)?;
        Ok(InstanceData {
            mesh: mesh.0,
            transform,
            inverse,
            mobility,
            mask,
        })
    }

    /// Checks that `count` more instances with `triangles` triangles in total fit.
    pub(crate) fn check_instance_room(
        &self,
        count: u64,
        triangles: u64,
        mobility: Mobility,
    ) -> Result<()> {
        if self.instances.len() as u64 + count > u64::from(self.limits.max_instances) {
            return Err(limit(format!(
                "a world holds at most {} instances",
                self.limits.max_instances
            )));
        }
        match mobility {
            Mobility::Static => {
                if self.static_triangles + triangles > u64::from(self.limits.max_static_triangles) {
                    return Err(limit(format!(
                        "static triangles would exceed {}",
                        self.limits.max_static_triangles
                    )));
                }
            }
            Mobility::Dynamic => {
                if u64::from(self.dynamic_instances) + count
                    > u64::from(self.limits.max_dynamic_instances)
                {
                    return Err(limit(format!(
                        "a world holds at most {} dynamic instances",
                        self.limits.max_dynamic_instances
                    )));
                }
                if self.dynamic_triangles + triangles > u64::from(self.limits.max_dynamic_triangles)
                {
                    return Err(limit(format!(
                        "dynamic triangles would exceed {}",
                        self.limits.max_dynamic_triangles
                    )));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn push_instance(&mut self, data: InstanceData) -> InstanceId {
        let tris = self.meshes[data.mesh as usize].triangles.len() as u64;
        match data.mobility {
            Mobility::Static => self.static_triangles += tris,
            Mobility::Dynamic => {
                self.dynamic_triangles += tris;
                self.dynamic_instances += 1;
            }
        }
        self.instances.push(data);
        InstanceId((self.instances.len() - 1) as u32)
    }

    /// Builds the BVHs, flattens the GPU layout and discovers plane clusters. On any
    /// error no world is produced.
    pub fn build(self) -> Result<AcousticWorld> {
        let budget = self.limits.build_work_budget;
        let mut work = 0u64;
        let build_error = |e: BuildError| match e {
            BuildError::Budget => AcousticsError::new(
                "acoustics.world.budget",
                format!("BVH build exceeded the {budget} operation budget"),
            ),
            BuildError::Depth => limit(format!(
                "BVH deeper than {} levels; simplify or split the geometry",
                bvh::MAX_BVH_DEPTH
            )),
        };
        let MeshTrees {
            nodes,
            triangles,
            triangle_source,
            mesh_records,
        } = mesh_trees(&self.meshes, &mut work, budget).map_err(build_error)?;

        let mut instances = Vec::with_capacity(self.instances.len());
        let mut records = Vec::with_capacity(self.instances.len());
        for inst in &self.instances {
            let mesh = &mesh_records[inst.mesh as usize];
            let empty = mesh.triangle_count == 0;
            instances.push(gpu_layout::GpuInstance {
                world_from_object: inst.transform,
                object_from_world: inst.inverse,
                node_offset: if empty { u32::MAX } else { mesh.node_offset },
                triangle_offset: mesh.triangle_offset,
                mask: u32::from(inst.mask),
                _pad: 0,
            });
            records.push(InstanceRecord {
                mesh: inst.mesh,
                mobility: inst.mobility,
                world_box: mesh.bounds.transformed(&inst.transform),
            });
        }

        let (top_nodes, top_members) =
            build_top_level(&records, &mut work, budget).map_err(build_error)?;

        let edges = EdgeSet::build(&self.meshes, &self.materials, &mut work, budget)
            .map_err(build_error)?;
        let gpu_materials = self
            .materials
            .iter()
            .map(|m| gpu_layout::GpuMaterial {
                reflect: m.absorption.map(|a| 1.0 - a),
                transmission: m.transmission,
                scattering: m.scattering,
                _pad: [0.0; 3],
            })
            .collect();

        let mut world = AcousticWorld {
            revision: self
                .revision
                .unwrap_or_else(|| NEXT_REVISION.fetch_add(1, Ordering::Relaxed)),
            dynamic_generation: 0,
            limits: self.limits,
            materials: self.materials,
            gpu_materials,
            meshes: mesh_records,
            nodes,
            top_nodes,
            top_members,
            triangles,
            triangle_source,
            instances,
            records,
            clusters: Vec::new(),
            cluster_offsets: Vec::new(),
            tri_cluster: Vec::new(),
            rooms: Vec::new(),
            proxy: self.proxy,
            dropped_degenerate: self.dropped_degenerate,
            edges,
        };
        let found = planes::discover(&world, self.limits.max_plane_clusters, &mut work, budget)?;
        world.clusters = found.clusters;
        world.cluster_offsets = found.offsets;
        world.tri_cluster = found.tri_cluster;
        world.rooms = self
            .rooms
            .iter()
            .map(|seed| RoomInfo::from_seed(seed, &world))
            .collect();
        Ok(world)
    }
}

/// Per-mesh BVHs and their leaf-ordered triangles.
struct MeshTrees {
    nodes: Vec<gpu_layout::BvhNode>,
    triangles: Vec<gpu_layout::GpuTriangle>,
    triangle_source: Vec<u32>,
    mesh_records: Vec<MeshRecord>,
}

/// Builds every mesh's BVH into one node array and lays out its triangles in
/// leaf order.
fn mesh_trees(
    meshes: &[MeshData],
    work: &mut u64,
    budget: u64,
) -> std::result::Result<MeshTrees, BuildError> {
    let mut nodes = Vec::new();
    let mut triangles = Vec::new();
    let mut triangle_source = Vec::new();
    let mut mesh_records = Vec::with_capacity(meshes.len());
    let mut order = Vec::new();
    for mesh in meshes {
        let triangle_offset = triangles.len() as u32;
        let node_offset = nodes.len() as u32;
        let bounds: Vec<Aabb> = mesh
            .triangles
            .iter()
            .map(|t| {
                let mut b = Aabb::EMPTY;
                for &v in t {
                    b.grow(mesh.positions[v as usize]);
                }
                b
            })
            .collect();
        bvh::build(
            &bounds,
            bvh::MESH_MAX_LEAF,
            triangle_offset,
            &mut nodes,
            &mut order,
            work,
            budget,
        )?;
        for &i in &order {
            let [a, b, c] = mesh.triangles[i as usize].map(|v| mesh.positions[v as usize]);
            let material = u32::from(mesh.materials[i as usize].0);
            triangles.push(gpu_layout::GpuTriangle {
                v0: [a[0], a[1], a[2], f32::from_bits(material)],
                v1: [b[0], b[1], b[2], f32::from_bits(mesh.source[i as usize])],
                v2: [c[0], c[1], c[2], 0.0],
            });
            triangle_source.push(mesh.source[i as usize]);
        }
        mesh_records.push(MeshRecord {
            node_offset,
            triangle_offset,
            triangle_count: mesh.triangles.len() as u32,
            bounds: mesh.bounds,
        });
    }

    Ok(MeshTrees {
        nodes,
        triangles,
        triangle_source,
        mesh_records,
    })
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

/// Builds the instance-level tree over instances with non-empty meshes. Leaves hold
/// exactly one instance and store its index.
fn build_top_level(
    records: &[InstanceRecord],
    work: &mut u64,
    budget: u64,
) -> std::result::Result<(Vec<gpu_layout::BvhNode>, Vec<u32>), BuildError> {
    let members: Vec<u32> = (0..records.len() as u32)
        .filter(|&i| !records[i as usize].world_box.is_empty())
        .collect();
    let boxes: Vec<Aabb> = members
        .iter()
        .map(|&i| records[i as usize].world_box)
        .collect();
    let mut nodes = Vec::new();
    let mut order = Vec::new();
    bvh::build(&boxes, 1, 0, &mut nodes, &mut order, work, budget)?;
    for node in &mut nodes {
        if node.count > 0 {
            node.left_or_first = members[order[node.left_or_first as usize] as usize];
        }
    }
    Ok((nodes, members))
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

/// Built world (structure of arrays). Clone it to give a copy to another thread.
#[derive(Clone, Debug)]
pub struct AcousticWorld {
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
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Incremented by every `set_instance_transform`; backends compare it to detect
    /// moved dynamic instances without a rebuild.
    pub fn dynamic_generation(&self) -> u64 {
        self.dynamic_generation
    }
    pub fn limits(&self) -> WorldLimits {
        self.limits
    }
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
    pub fn materials(&self) -> &[AcousticMaterial] {
        &self.materials
    }
    pub fn material(&self, id: MaterialId) -> Option<&AcousticMaterial> {
        self.materials.get(usize::from(id.0))
    }
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }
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
