//! The charts of a second UV set: connected pieces of the surface in the UV plane.
use super::geometry::{corners, pick, uv_area2};
use crate::error::Uv2Problem;
use crate::types::BakeMesh;

/// An edge at the rim of a chart.
pub(super) struct BoundaryEdge {
    /// Vertex indices of its ends.
    pub(super) vertices: [u32; 2],
    /// Identifies the chart within the mesh.
    pub(super) chart: u32,
}

/// Sorts `triangles` into charts and returns the rims.
///
/// Two triangles belong to one chart if a chain of common vertices joins them. Vertices are the
/// same if position and UV2 are, so splits for normals or materials do not cut a chart. The mesh
/// must have passed the checks of `plan`; `triangles` holds those with an area in space.
///
/// Fails with [`Uv2Problem::Degenerate`] if no triangle of some chart has an area in the UV plane.
pub(super) fn chart_rims(
    mesh: &BakeMesh,
    triangles: &[u32],
) -> Result<Vec<BoundaryEdge>, Uv2Problem> {
    let same = merged_vertices(mesh);
    let mut sets = Sets::new(mesh.positions.len());
    let mut edges = Vec::new();
    let mut flat = Vec::new();
    let mut lit = Vec::new();
    for &triangle in triangles {
        let Some(corners) = corners(mesh, triangle) else {
            continue;
        };
        let Some(uv) = pick(&mesh.uv2, corners) else {
            continue;
        };
        let [a, b, c] = corners.map(|vertex| same[vertex]);
        sets.join(a, b);
        sets.join(a, c);
        let area2 = uv_area2(uv);
        if area2 == 0.0 {
            flat.push(a);
            continue;
        }
        lit.push(a);
        edges.extend([(a, b), (b, c), (c, a)].map(|(from, to)| {
            // The side of the edge, seen from its lower to its higher vertex, that the
            // triangle lies on.
            let side = (area2 > 0.0) == (from < to);
            (from.min(to), from.max(to), side)
        }));
    }
    let mut has_area = vec![false; mesh.positions.len()];
    for a in lit {
        has_area[sets.root(a) as usize] = true;
    }
    if flat.iter().any(|&a| !has_area[sets.root(a) as usize]) {
        return Err(Uv2Problem::Degenerate);
    }
    Ok(rims(edges, &mut sets))
}

/// Keeps the edges that have triangles on one side only.
fn rims(mut edges: Vec<(u32, u32, bool)>, sets: &mut Sets) -> Vec<BoundaryEdge> {
    edges.sort_unstable();
    edges
        .chunk_by(|a, b| (a.0, a.1) == (b.0, b.1))
        // Sorted by side last, so a group with both sides starts and ends differently.
        .filter(|group| group[0].2 == group[group.len() - 1].2)
        .map(|group| BoundaryEdge {
            vertices: [group[0].0, group[0].1],
            chart: sets.root(group[0].0),
        })
        .collect()
}

/// For each vertex, the lowest vertex with the same position and UV2.
fn merged_vertices(mesh: &BakeMesh) -> Vec<u32> {
    // Adding 0 turns -0 into 0, which is the same place.
    let bits = |value: f32| (value + 0.0).to_bits();
    let place = |vertex: u32| {
        let vertex = vertex as usize;
        (mesh.positions[vertex].map(bits), mesh.uv2[vertex].map(bits))
    };
    let mut order: Vec<u32> = (0..mesh.positions.len() as u32).collect();
    order.sort_unstable_by_key(|&vertex| (place(vertex), vertex));
    let mut same = vec![0; order.len()];
    for group in order.chunk_by(|&a, &b| place(a) == place(b)) {
        for &vertex in group {
            same[vertex as usize] = group[0];
        }
    }
    same
}

/// Disjoint sets of vertices, each named after its lowest member.
struct Sets(Vec<u32>);

impl Sets {
    fn new(count: usize) -> Self {
        Self((0..count as u32).collect())
    }

    fn root(&mut self, mut vertex: u32) -> u32 {
        while self.0[vertex as usize] != vertex {
            let above = self.0[self.0[vertex as usize] as usize];
            self.0[vertex as usize] = above;
            vertex = above;
        }
        vertex
    }

    fn join(&mut self, a: u32, b: u32) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a.max(b) as usize] = a.min(b);
    }
}
