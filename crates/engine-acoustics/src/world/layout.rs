//! Flat `#[repr(C)]` layouts shared by CPU traversal and the GPU tiers.

/// Borrowed slices of the flat layouts shared by CPU traversal and WGSL.
/// `top_nodes` is the instance-level BVH; `nodes` holds all per-mesh BVHs.
#[derive(Clone, Copy, Debug)]
pub struct GpuWorldView<'a> {
    pub nodes: &'a [gpu_layout::BvhNode],
    pub top_nodes: &'a [gpu_layout::BvhNode],
    pub triangles: &'a [gpu_layout::GpuTriangle],
    pub instances: &'a [gpu_layout::GpuInstance],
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
        pub min: [f32; 3],
        pub left_or_first: u32,
        pub max: [f32; 3],
        pub count: u32,
    }
    /// 48 bytes. `v0[3]` holds the material id as `f32` bits.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
    pub struct GpuTriangle {
        pub v0: [f32; 4],
        pub v1: [f32; 4],
        pub v2: [f32; 4],
    }
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
    pub struct GpuInstance {
        pub world_from_object: [f32; 12],
        pub object_from_world: [f32; 12],
        pub node_offset: u32,
        pub triangle_offset: u32,
        pub mask: u32,
        pub _pad: u32,
    }
    /// `reflect` is `1 - absorption`.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
    pub struct GpuMaterial {
        pub reflect: [f32; BANDS],
        pub transmission: [f32; BANDS],
        pub scattering: f32,
        pub _pad: [f32; 3],
    }

    const _: () = {
        assert!(size_of::<BvhNode>() == 32);
        assert!(size_of::<GpuTriangle>() == 48);
        assert!(size_of::<GpuInstance>() == 112);
        assert!(size_of::<GpuMaterial>() == 16 + 8 * BANDS);
    };
}
