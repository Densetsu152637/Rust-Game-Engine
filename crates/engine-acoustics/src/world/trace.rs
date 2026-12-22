//! Ray traversal of the two-level world (CPU reference of the GPU tiers).

use super::{AcousticWorld, RawHit, STACK, gpu_layout};
use crate::math::{self, Vec3};
use crate::{BandGains, InstanceId, MaterialId};

impl AcousticWorld {
    /// Nearest hit along `origin + t * dir` for `t` in `(0, t_max]`, considering
    /// instances whose mask shares a bit with `mask`. `t` is in units of `dir`'s
    /// length. Returns `None` for zero or non-finite input.
    pub fn raycast(&self, origin: [f32; 3], dir: [f32; 3], t_max: f32, mask: u8) -> Option<Hit> {
        if !math::finite3(origin) || !math::finite3(dir) || dir == [0.0; 3] || t_max.is_nan() {
            return None;
        }
        self.nearest(origin, dir, 0.0, t_max, mask)
            .map(|h| self.resolve(h, dir))
    }

    /// Nearest hit for `t` in `(t_min, t_max]`. Among equal `t`, the lowest
    /// `(instance, triangle)` wins, so the result does not depend on traversal order.
    pub(crate) fn nearest(
        &self,
        origin: Vec3,
        dir: Vec3,
        t_min: f32,
        t_max: f32,
        mask: u8,
    ) -> Option<RawHit> {
        if self.top_nodes.is_empty() {
            return None;
        }
        let inv = dir.map(|d| 1.0 / d);
        let mut best: Option<RawHit> = None;
        let mut best_t = t_max;
        let mut stack = [0u32; STACK];
        let mut sp = 1usize;
        let mut mesh_stack = [0u32; STACK];
        while sp > 0 {
            sp -= 1;
            let node = self.top_nodes[stack[sp] as usize];
            if math::ray_aabb(node.min, node.max, origin, inv, t_min, best_t).is_none() {
                continue;
            }
            if node.count > 0 {
                let index = node.left_or_first;
                let inst = &self.instances[index as usize];
                if inst.mask & u32::from(mask) == 0 || inst.node_offset == u32::MAX {
                    continue;
                }
                let o = math::transform_point(&inst.object_from_world, origin);
                let d = math::transform_vector(&inst.object_from_world, dir);
                let mut walk = MeshWalk {
                    instance: index,
                    t_min,
                    best_t: &mut best_t,
                    best: &mut best,
                };
                self.trace_mesh(inst.node_offset, o, d, &mut walk, &mut mesh_stack);
                continue;
            }
            let (l, r) = (node.left_or_first as usize, node.left_or_first as usize + 1);
            let tl = math::ray_aabb(
                self.top_nodes[l].min,
                self.top_nodes[l].max,
                origin,
                inv,
                t_min,
                best_t,
            );
            let tr = math::ray_aabb(
                self.top_nodes[r].min,
                self.top_nodes[r].max,
                origin,
                inv,
                t_min,
                best_t,
            );
            push_ordered(&mut stack, &mut sp, (l as u32, tl), (r as u32, tr));
        }
        best
    }

    fn trace_mesh(
        &self,
        root: u32,
        o: Vec3,
        d: Vec3,
        walk: &mut MeshWalk<'_>,
        stack: &mut [u32; STACK],
    ) {
        let inv = d.map(|v| 1.0 / v);
        let mut sp = 1usize;
        stack[0] = root;
        while sp > 0 {
            sp -= 1;
            let node = self.nodes[stack[sp] as usize];
            if math::ray_aabb(node.min, node.max, o, inv, walk.t_min, *walk.best_t).is_none() {
                continue;
            }
            if node.count > 0 {
                for tri in node.left_or_first..node.left_or_first + node.count {
                    let g = &self.triangles[tri as usize];
                    let hit = math::ray_triangle(
                        o,
                        d,
                        [g.v0[0], g.v0[1], g.v0[2]],
                        [g.v1[0], g.v1[1], g.v1[2]],
                        [g.v2[0], g.v2[1], g.v2[2]],
                        walk.t_min,
                        *walk.best_t,
                    );
                    if let Some(t) = hit {
                        walk.offer(t, tri);
                    }
                }
                continue;
            }
            let (l, r) = (node.left_or_first as usize, node.left_or_first as usize + 1);
            let tl = math::ray_aabb(
                self.nodes[l].min,
                self.nodes[l].max,
                o,
                inv,
                walk.t_min,
                *walk.best_t,
            );
            let tr = math::ray_aabb(
                self.nodes[r].min,
                self.nodes[r].max,
                o,
                inv,
                walk.t_min,
                *walk.best_t,
            );
            push_ordered(stack, &mut sp, (l as u32, tl), (r as u32, tr));
        }
    }

    /// World-space unit normal of a hit, facing against `dir`.
    pub(crate) fn hit_normal(&self, hit: &RawHit, dir: Vec3) -> Vec3 {
        let inst = &self.instances[hit.instance as usize];
        let g = &self.triangles[hit.triangle as usize];
        let v0 = [g.v0[0], g.v0[1], g.v0[2]];
        let e1 = math::sub([g.v1[0], g.v1[1], g.v1[2]], v0);
        let e2 = math::sub([g.v2[0], g.v2[1], g.v2[2]], v0);
        let n = math::transform_normal(&inst.object_from_world, math::cross(e1, e2));
        let n = math::normalize(n).unwrap_or([0.0, 1.0, 0.0]);
        if math::dot(n, dir) > 0.0 {
            math::scale(n, -1.0)
        } else {
            n
        }
    }
    pub(crate) fn hit_material(&self, hit: &RawHit) -> MaterialId {
        MaterialId(self.triangles[hit.triangle as usize].v0[3].to_bits() as u16)
    }
    pub(crate) fn gpu_material(&self, id: MaterialId) -> &gpu_layout::GpuMaterial {
        &self.gpu_materials[usize::from(id.0)]
    }
    pub(crate) fn transmission(&self, id: MaterialId) -> BandGains {
        self.materials[usize::from(id.0)].transmission
    }
    /// Plane cluster of a hit, when it is on a static instance.
    pub(crate) fn hit_cluster(&self, hit: &RawHit) -> Option<u32> {
        let offset = *self.cluster_offsets.get(hit.instance as usize)?;
        if offset == u32::MAX {
            return None;
        }
        let local = hit.triangle - self.instances[hit.instance as usize].triangle_offset;
        self.tri_cluster.get((offset + local) as usize).copied()
    }
    fn resolve(&self, hit: RawHit, dir: Vec3) -> Hit {
        Hit {
            t: hit.t,
            instance: InstanceId(hit.instance),
            triangle: self.triangle_source[hit.triangle as usize],
            material: self.hit_material(&hit),
            normal: self.hit_normal(&hit, dir),
        }
    }

    /// Reference nearest hit that tests every triangle of every instance (no BVH),
    /// with the same intersection routine and tie-break as [`Self::raycast`]. For
    /// validation and parity tests.
    pub fn raycast_brute_force(
        &self,
        origin: [f32; 3],
        dir: [f32; 3],
        t_max: f32,
        mask: u8,
    ) -> Option<Hit> {
        if !math::finite3(origin) || !math::finite3(dir) || dir == [0.0; 3] || t_max.is_nan() {
            return None;
        }
        let mut best: Option<RawHit> = None;
        let mut best_t = t_max;
        for (i, inst) in self.instances.iter().enumerate() {
            if inst.mask & u32::from(mask) == 0 || inst.node_offset == u32::MAX {
                continue;
            }
            let mesh = &self.meshes[self.records[i].mesh as usize];
            let o = math::transform_point(&inst.object_from_world, origin);
            let d = math::transform_vector(&inst.object_from_world, dir);
            let mut walk = MeshWalk {
                instance: i as u32,
                t_min: 0.0,
                best_t: &mut best_t,
                best: &mut best,
            };
            for tri in mesh.triangle_offset..mesh.triangle_offset + mesh.triangle_count {
                let g = &self.triangles[tri as usize];
                let hit = math::ray_triangle(
                    o,
                    d,
                    [g.v0[0], g.v0[1], g.v0[2]],
                    [g.v1[0], g.v1[1], g.v1[2]],
                    [g.v2[0], g.v2[1], g.v2[2]],
                    0.0,
                    *walk.best_t,
                );
                if let Some(t) = hit {
                    walk.offer(t, tri);
                }
            }
        }
        best.map(|h| self.resolve(h, dir))
    }
}

struct MeshWalk<'a> {
    instance: u32,
    t_min: f32,
    best_t: &'a mut f32,
    best: &'a mut Option<RawHit>,
}
impl MeshWalk<'_> {
    #[inline]
    fn offer(&mut self, t: f32, triangle: u32) {
        let better = match self.best {
            None => true,
            Some(b) => {
                t < b.t || (t == b.t && (self.instance, triangle) < (b.instance, b.triangle))
            }
        };
        if better {
            *self.best_t = t;
            *self.best = Some(RawHit {
                t,
                instance: self.instance,
                triangle,
            });
        }
    }
}

/// Pushes the children that the ray enters, farther first so the nearer is popped
/// next.
#[inline]
fn push_ordered(
    stack: &mut [u32; STACK],
    sp: &mut usize,
    (l, tl): (u32, Option<f32>),
    (r, tr): (u32, Option<f32>),
) {
    match (tl, tr) {
        (Some(a), Some(b)) => {
            let (near, far) = if b < a { (r, l) } else { (l, r) };
            stack[*sp] = far;
            stack[*sp + 1] = near;
            *sp += 2;
        }
        (Some(_), None) => {
            stack[*sp] = l;
            *sp += 1;
        }
        (None, Some(_)) => {
            stack[*sp] = r;
            *sp += 1;
        }
        (None, None) => {}
    }
}

/// The nearest surface a ray hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// Distance along the ray, in units of its direction length.
    pub t: f32,
    /// Instance hit.
    pub instance: InstanceId,
    /// Index of the triangle in the mesh as it was added (before degenerate
    /// triangles were dropped and the BVH reordered them).
    pub triangle: u32,
    /// Material of the triangle.
    pub material: MaterialId,
    /// Unit world-space normal facing the incoming ray.
    pub normal: [f32; 3],
}
