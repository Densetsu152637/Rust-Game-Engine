//! Diffraction edges extracted from the acoustic meshes at build time, with one
//! bounding-volume tree per mesh for region queries (section 5.4.1b).
//!
//! An edge is kept when it can bend sound into a geometric shadow:
//!
//! * a **free edge** (one adjacent triangle: the rim of a thin wall, a door
//!   frame cut into a single-sided panel), modelled as a knife edge;
//! * a **crease** (two adjacent triangles) whose interior wedge angle is at most
//!   [`MAX_WEDGE_ANGLE_DEG`]; the solid side is the smaller of the two sectors
//!   between the faces, so the same rule serves pillar corners seen from
//!   outside and room corners seen from inside (where both endpoints lie in the
//!   sector and the edge is skipped by the query).
//!
//! Vertices are welded by exact position, so unwelded meshes still find their
//! creases. Edges shared by more than two triangles (non-manifold) are skipped.

use crate::bvh::{self, BuildError};
use crate::gpu_layout::BvhNode;
use crate::math::{self, Aabb, Vec3};
use crate::world::MeshData;
use crate::{AcousticMaterial, BandGains};
use std::collections::{BTreeMap, HashMap};

/// Largest interior wedge angle of a crease that is kept as a diffraction edge
/// (flatter creases are treated as part of a smooth surface).
pub const MAX_WEDGE_ANGLE_DEG: f32 = 165.0;
/// Edges per leaf of the per-mesh edge trees.
const EDGE_MAX_LEAF: usize = 4;

/// One diffraction edge in object space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Edge {
    pub a: Vec3,
    pub b: Vec3,
    /// Unit in-face directions perpendicular to the edge, pointing into each
    /// adjacent face; `faces[1]` is zero for a free edge.
    pub faces: [Vec3; 2],
    /// Energy transmission through the solid at the edge: the product over the
    /// adjacent faces.
    pub transmission: BandGains,
}

/// The edges of one mesh: a range of [`EdgeSet::edges`] and the root of its tree.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct MeshEdges {
    /// Root in [`EdgeSet::nodes`], `u32::MAX` when the mesh has no edges.
    pub root: u32,
    pub first: u32,
    pub count: u32,
}

/// All meshes' edges (each mesh's in its tree's leaf order) and trees.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct EdgeSet {
    pub edges: Vec<Edge>,
    pub nodes: Vec<BvhNode>,
    pub meshes: Vec<MeshEdges>,
}

impl EdgeSet {
    /// Extracts and indexes the edges of every mesh. `work` is charged like the
    /// triangle trees and the build fails once it exceeds `budget`.
    pub(crate) fn build(
        meshes: &[MeshData],
        materials: &[AcousticMaterial],
        work: &mut u64,
        budget: u64,
    ) -> Result<Self, BuildError> {
        let mut set = Self::default();
        let mut order = Vec::new();
        for mesh in meshes {
            let edges = extract(mesh, materials);
            *work += edges.len() as u64;
            if *work > budget {
                return Err(BuildError::Budget);
            }
            let first = set.edges.len() as u32;
            if edges.is_empty() {
                set.meshes.push(MeshEdges {
                    root: u32::MAX,
                    first,
                    count: 0,
                });
                continue;
            }
            let bounds: Vec<Aabb> = edges
                .iter()
                .map(|e| {
                    let mut b = Aabb::EMPTY;
                    b.grow(e.a);
                    b.grow(e.b);
                    b
                })
                .collect();
            let root = set.nodes.len() as u32;
            bvh::build(
                &bounds,
                EDGE_MAX_LEAF,
                first,
                &mut set.nodes,
                &mut order,
                work,
                budget,
            )?;
            set.edges.extend(order.iter().map(|&i| edges[i as usize]));
            set.meshes.push(MeshEdges {
                root,
                first,
                count: edges.len() as u32,
            });
        }
        Ok(set)
    }

    /// Calls `visit` with the absolute index of every edge of `mesh` whose box
    /// overlaps `query` (object space), in tree order, until it returns `false`.
    pub(crate) fn query(&self, mesh: u32, query: &Aabb, mut visit: impl FnMut(u32) -> bool) {
        let Some(m) = self.meshes.get(mesh as usize) else {
            return;
        };
        if m.root == u32::MAX {
            return;
        }
        let overlaps =
            |n: &BvhNode| (0..3).all(|i| n.min[i] <= query.max[i] && n.max[i] >= query.min[i]);
        let mut stack = [0u32; 64];
        stack[0] = m.root;
        let mut sp = 1;
        while sp > 0 {
            sp -= 1;
            let node = self.nodes[stack[sp] as usize];
            if !overlaps(&node) {
                continue;
            }
            if node.count > 0 {
                for i in node.left_or_first..node.left_or_first + node.count {
                    let e = &self.edges[i as usize];
                    let hit = (0..3).all(|k| {
                        e.a[k].min(e.b[k]) <= query.max[k] && e.a[k].max(e.b[k]) >= query.min[k]
                    });
                    if hit && !visit(i) {
                        return;
                    }
                }
                continue;
            }
            // Right first so the left child is visited first.
            if sp + 2 <= stack.len() {
                stack[sp] = node.left_or_first + 1;
                stack[sp + 1] = node.left_or_first;
                sp += 2;
            }
        }
    }
}

/// Unit direction from the edge into the face through `apex`, perpendicular to
/// the edge `a -> b`.
fn face_direction(a: Vec3, b: Vec3, apex: Vec3) -> Option<Vec3> {
    let u = math::normalize(math::sub(b, a))?;
    let w = math::sub(apex, a);
    math::normalize(math::sub(w, math::scale(u, math::dot(w, u))))
}

fn edges_by_vertex_pair(mesh: &MeshData) -> BTreeMap<(u32, u32), Vec<(usize, u32)>> {
    // Weld by exact position so seams between unshared vertices still pair up.
    let mut welded: HashMap<[u32; 3], u32> = HashMap::new();
    let canonical: Vec<u32> = mesh
        .positions
        .iter()
        .enumerate()
        .map(|(i, p)| *welded.entry(p.map(f32::to_bits)).or_insert(i as u32))
        .collect();
    let mut pairs: BTreeMap<(u32, u32), Vec<(usize, u32)>> = BTreeMap::new();
    for (t, tri) in mesh.triangles.iter().enumerate() {
        let v = tri.map(|i| canonical[i as usize]);
        for k in 0..3 {
            let (a, b, apex) = (v[k], v[(k + 1) % 3], v[(k + 2) % 3]);
            if a != b {
                pairs
                    .entry((a.min(b), a.max(b)))
                    .or_default()
                    .push((t, apex));
            }
        }
    }
    pairs
}

/// The diffraction edges of one mesh, in a deterministic order.
fn extract(mesh: &MeshData, materials: &[AcousticMaterial]) -> Vec<Edge> {
    let min_cos = MAX_WEDGE_ANGLE_DEG.to_radians().cos();
    let transmission = |t: usize| {
        materials
            .get(usize::from(mesh.materials[t].0))
            .map_or([0.0; crate::BANDS], |m| m.transmission)
    };
    let pos = |i: u32| mesh.positions[i as usize];
    edges_by_vertex_pair(mesh)
        .into_iter()
        .filter_map(|((a, b), tris)| {
            let (pa, pb) = (pos(a), pos(b));
            match tris.as_slice() {
                [(t, apex)] => Some(Edge {
                    a: pa,
                    b: pb,
                    faces: [face_direction(pa, pb, pos(*apex))?, [0.0; 3]],
                    transmission: transmission(*t),
                }),
                [(t1, c1), (t2, c2)] => {
                    let f1 = face_direction(pa, pb, pos(*c1))?;
                    let f2 = face_direction(pa, pb, pos(*c2))?;
                    let cos = math::dot(f1, f2);
                    // A fold back onto itself has no defined solid side.
                    if cos < min_cos || cos > 0.999 {
                        return None;
                    }
                    let (m1, m2) = (transmission(*t1), transmission(*t2));
                    Some(Edge {
                        a: pa,
                        b: pb,
                        faces: [f1, f2],
                        transmission: std::array::from_fn(|i| m1[i] * m2[i]),
                    })
                }
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MaterialId;

    fn mesh(positions: Vec<Vec3>, triangles: Vec<[u32; 3]>) -> MeshData {
        let n = triangles.len();
        MeshData {
            positions,
            triangles,
            materials: vec![MaterialId(0); n],
            source: (0..n as u32).collect(),
            bounds: Aabb::EMPTY,
        }
    }

    fn material() -> AcousticMaterial {
        AcousticMaterial {
            absorption: [0.5; crate::BANDS],
            scattering: 0.0,
            transmission: [0.1; crate::BANDS],
        }
    }

    #[test]
    fn a_quad_has_four_free_edges_and_no_diagonal() {
        let quad = mesh(
            vec![[0.0; 3], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let edges = extract(&quad, &[material()]);
        assert_eq!(edges.len(), 4, "the flat diagonal is not an edge");
        assert!(edges.iter().all(|e| e.faces[1] == [0.0; 3]));
        assert!(edges.iter().all(|e| (e.transmission[0] - 0.1).abs() < 1e-7));
    }

    #[test]
    fn box_creases_are_wedges_with_the_solid_inside() {
        let b = crate::reference::box_mesh([0.0; 3], [1.0; 3], MaterialId(0));
        let data = mesh(b.positions, b.triangles);
        let edges = extract(&data, &[material()]);
        // Twelve box edges; the six face diagonals are flat.
        assert_eq!(edges.len(), 12);
        for e in &edges {
            assert!(
                math::dot(e.faces[0], e.faces[1]).abs() < 1e-6,
                "90 degree wedge"
            );
            // The solid sector (between the faces) points into the box.
            let mid = math::scale(math::add(e.a, e.b), 0.5);
            let inward = math::add(e.faces[0], e.faces[1]);
            let p = math::add(mid, math::scale(inward, 0.1));
            assert!(p.iter().all(|c| (0.0..=1.0).contains(c)), "{p:?}");
            assert!((e.transmission[0] - 0.01).abs() < 1e-7);
        }
    }

    #[test]
    fn the_tree_finds_exactly_the_overlapping_edges() {
        let b = crate::reference::box_mesh([0.0; 3], [1.0; 3], MaterialId(0));
        let data = mesh(b.positions, b.triangles);
        let mut work = 0;
        let set = EdgeSet::build(&[data], &[material()], &mut work, u64::MAX).unwrap();
        let mut query = Aabb::EMPTY;
        query.grow([-0.1, -0.1, -0.1]);
        query.grow([0.1, 0.1, 1.1]);
        let mut found = Vec::new();
        set.query(0, &query, |i| {
            found.push(i);
            true
        });
        // The three edges at the origin corner plus the one along z at x = y = 0
        // reaching the far corner: edges touching x, y <= 0.1.
        let near: Vec<u32> = (0..set.edges.len() as u32)
            .filter(|&i| {
                let e = &set.edges[i as usize];
                e.a[0].min(e.b[0]) <= 0.1 && e.a[1].min(e.b[1]) <= 0.1
            })
            .collect();
        found.sort_unstable();
        assert_eq!(found, near);
    }
}
