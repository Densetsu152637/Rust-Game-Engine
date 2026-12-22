//! Flat `#[repr(C)]` layouts shared by CPU traversal and the GPU tiers.

/// Borrowed slices of the flat layouts shared by CPU traversal and WGSL.
/// `top_nodes` is the instance-level BVH; `nodes` holds all per-mesh BVHs.
#[derive(Clone, Copy, Debug)]
pub struct GpuWorldView<'a> {
    /// Mesh-level BVH nodes of all meshes.
    pub nodes: &'a [gpu_layout::BvhNode],
    /// Instance-level BVH nodes.
    pub top_nodes: &'a [gpu_layout::BvhNode],
    /// Triangles in BVH leaf order.
    pub triangles: &'a [gpu_layout::GpuTriangle],
    /// Instances, by `InstanceId`.
    pub instances: &'a [gpu_layout::GpuInstance],
    /// Materials, by `MaterialId`.
    pub materials: &'a [gpu_layout::GpuMaterial],
}

/// `#[repr(C)]` Pod layouts, identical for CPU traversal and WGSL.
///
/// Conventions beyond the field comments:
///
/// - `BvhNode`: children are absolute indices into the same array (`nodes` or
///   `top_nodes`) and always follow their parent. Mesh leaves have
///   `count` in `1..=4` and `left_or_first` indexes `triangles` absolutely.
///   Instance-level leaves have `count == 1` and `left_or_first` is the instance
///   index (`InstanceId`). The root of `top_nodes` is index 0; an empty world has no
///   `top_nodes`. Trees are at most `MAX_BVH_DEPTH` (48) levels deep, so a
///   depth-first walk pushing both children needs at most 49 entries per tree.
/// - `GpuTriangle`: object-space vertices of one mesh, in that mesh's leaf order
///   starting at `GpuInstance::triangle_offset`. `v0[3]` is the material index
///   (`MaterialId`) as `f32` bits, `v1[3]` the original triangle index as `f32`
///   bits, `v2[3]` is zero. Triangles are double-sided.
/// - `GpuInstance`: row-major 3x4 `world_from_object` and its inverse
///   `object_from_world`. Rays are transformed into object space without
///   renormalising the direction, so `t` stays in world units. The normal matrix is
///   the transpose of the linear part of `object_from_world`. `node_offset` is the
///   mesh's root in `nodes` (`u32::MAX` for a mesh without triangles; such
///   instances are not in `top_nodes`). `mask` holds the 8-bit instance mask.
/// - `GpuMaterial`: indexed by `MaterialId`; `reflect = 1 - absorption`.
pub mod gpu_layout {
    use crate::BANDS;
    use bytemuck::{Pod, Zeroable};

    /// 32 bytes. `count == 0` is interior (children `left_or_first` and `+1`).
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
    pub struct BvhNode {
        /// Lower corner of the box.
        pub min: [f32; 3],
        /// First child (interior) or first entry (leaf).
        pub left_or_first: u32,
        /// Upper corner of the box.
        pub max: [f32; 3],
        /// Number of entries; 0 for an interior node.
        pub count: u32,
    }
    /// 48 bytes. `v0[3]` holds the material id as `f32` bits.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
    pub struct GpuTriangle {
        /// First vertex and material id.
        pub v0: [f32; 4],
        /// Second vertex and original triangle index.
        pub v1: [f32; 4],
        /// Third vertex.
        pub v2: [f32; 4],
    }
    /// One placed mesh.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
    pub struct GpuInstance {
        /// Row-major 3x4 transform.
        pub world_from_object: [f32; 12],
        /// Inverse transform.
        pub object_from_world: [f32; 12],
        /// Root node of the mesh, `u32::MAX` if empty.
        pub node_offset: u32,
        /// First triangle of the mesh.
        pub triangle_offset: u32,
        /// 8-bit instance mask.
        pub mask: u32,
        /// Padding.
        pub _pad: u32,
    }
    /// `reflect` is `1 - absorption`.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
    pub struct GpuMaterial {
        /// `1 - absorption` per band.
        pub reflect: [f32; BANDS],
        /// Transmission per band.
        pub transmission: [f32; BANDS],
        /// Scattering coefficient.
        pub scattering: f32,
        /// Padding.
        pub _pad: [f32; 3],
    }

    const _: () = {
        assert!(size_of::<BvhNode>() == 32);
        assert!(size_of::<GpuTriangle>() == 48);
        assert!(size_of::<GpuInstance>() == 112);
        assert!(size_of::<GpuMaterial>() == 16 + 8 * BANDS);
    };
}
