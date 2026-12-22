//! Which meshes have an inside that no light belongs in.
use crate::atlas::geometry::{Vector, corners, cross3, dot, pick, sub};
use crate::types::BakeMesh;

/// Whether a mesh is a solid body seen from outside, like a crate: closed, and wound so that its
/// normals point out. An open plane is not closed, and a room wound inwards has a negative volume.
///
/// The winding is that of the mesh. A mirroring transform turns it around in world space without
/// making a room of a crate; the scene accounts for it. The indices must be valid.
pub(super) fn is_solid(mesh: &BakeMesh) -> bool {
    is_closed(mesh) && encloses_volume(mesh)
}

/// Whether every edge joins exactly two triangles that run along it in opposite directions, after
/// vertices at the same position are made one.
fn is_closed(mesh: &BakeMesh) -> bool {
    let welded = weld(&mesh.positions);
    let mut edges = Vec::with_capacity(mesh.indices.len());
    for corners in mesh.indices.as_chunks::<3>().0 {
        let [a, b, c] = corners.map(|vertex| welded[vertex as usize]);
        // Such a triangle is an edge, as at the poles of a sphere. Its neighbours share it.
        if a == b || b == c || c == a {
            continue;
        }
        edges.extend([(a, b), (b, c), (c, a)].map(|(a, b)| (a.min(b), a.max(b), a < b)));
    }
    edges.sort_unstable();
    let (pairs, rest) = edges.as_chunks::<2>();
    // Three or more triangles at an edge put two equal entries next to each other in a pair, or
    // shift the pairs so that a later one joins different edges.
    !pairs.is_empty()
        && rest.is_empty()
        && pairs
            .iter()
            .all(|[one, other]| (one.0, one.1) == (other.0, other.1) && one.2 != other.2)
}

/// One number per vertex, the same for vertices at the same position.
fn weld(positions: &[[f32; 3]]) -> Vec<u32> {
    // Adding zero turns -0 into 0.
    let key = |vertex: u32| positions[vertex as usize].map(|value| (value + 0.0).to_bits());
    let mut order: Vec<u32> = (0..positions.len() as u32).collect();
    order.sort_unstable_by_key(|&vertex| key(vertex));
    let mut welded = vec![0; positions.len()];
    let mut number = 0;
    for pair in order.windows(2) {
        number += u32::from(key(pair[0]) != key(pair[1]));
        welded[pair[1] as usize] = number;
    }
    welded
}

/// Whether the signed volume is above rounding error.
fn encloses_volume(mesh: &BakeMesh) -> bool {
    let Some(origin) = mesh.positions.first().map(|first| first.map(f64::from)) else {
        return false;
    };
    let (mut volume, mut magnitude) = (0.0, 0.0);
    for triangle in 0..(mesh.indices.len() / 3) as u32 {
        let positions = corners(mesh, triangle).and_then(|c| pick(&mesh.positions, c));
        let Some(positions) = positions else { continue };
        let [a, b, c]: [Vector; 3] = positions.map(|position| sub(position, origin));
        let part = dot(a, cross3(b, c));
        volume += part;
        magnitude += part.abs();
    }
    volume > 1.0e-12 * magnitude
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit cube with the vertices of each face on their own.
    fn cube() -> BakeMesh {
        let mut mesh = BakeMesh {
            positions: Vec::new(),
            normals: Vec::new(),
            uv: Vec::new(),
            uv2: Vec::new(),
            colors: Vec::new(),
            indices: Vec::new(),
        };
        for axis in 0..3 {
            for side in [0.0, 1.0] {
                let first = mesh.positions.len() as u32;
                for [u, v] in [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]] {
                    let mut position = [0.0_f32; 3];
                    position[axis] = side;
                    position[(axis + 1) % 3] = u;
                    position[(axis + 2) % 3] = v;
                    mesh.positions.push(position);
                }
                // Counterclockwise as seen from the positive end of the axis.
                let face = if side == 1.0 {
                    [0, 1, 2, 0, 2, 3]
                } else {
                    [0, 2, 1, 0, 3, 2]
                };
                mesh.indices.extend(face.map(|corner| first + corner));
            }
        }
        mesh
    }

    #[test]
    fn only_a_closed_mesh_wound_outwards_is_solid() {
        assert!(is_solid(&cube()));

        let mut room = cube();
        room.indices.reverse();
        assert!(!is_solid(&room), "wound inwards");

        let mut open = cube();
        open.indices.truncate(33);
        assert!(!is_solid(&open), "one triangle is missing");

        let mut twisted = cube();
        twisted.indices.swap(0, 1);
        assert!(!is_solid(&twisted), "one triangle is wound the other way");

        let mut fin = cube();
        fin.indices.extend([0, 1, 2]);
        assert!(!is_solid(&fin), "three triangles meet at an edge");

        let mut sheet = cube();
        sheet.indices = vec![0, 1, 2, 2, 1, 0];
        assert!(!is_solid(&sheet), "no volume");

        let mut empty = cube();
        empty.indices.clear();
        assert!(!is_solid(&empty));
    }

    #[test]
    fn a_triangle_that_is_only_an_edge_leaves_a_mesh_closed() {
        let mut mesh = cube();
        // Vertices 0 and 1 are an edge of the cube.
        mesh.indices.extend([0, 1, 1]);
        assert!(is_solid(&mesh));
    }
}
