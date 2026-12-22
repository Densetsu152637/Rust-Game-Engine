use super::*;
use crate::types::{BakeInstance, BakeMaterial, Sky};
use engine_bvh::math::{add, normalize};
use engine_bvh::rng::{Pcg, cosine_hemisphere};

/// The corners of the test room. No coordinate is a round binary number.
const LOW: Vec3 = [-1.9, -1.3, -2.1];
const HIGH: Vec3 = [1.7, 1.6, 2.3];

/// A closed box whose 12 triangles share 8 vertices, turned about a skew axis, so that rounding
/// moves every point to one side of its wall or the other.
fn turned_room() -> Scene {
    let positions = (0..8)
        .map(|corner| [0, 1, 2].map(|axis| [LOW, HIGH][corner >> axis & 1][axis]))
        .collect();
    // Each face at the low end of an axis, and the one at the high end.
    let faces: [([u32; 4], u32); 3] = [([0, 2, 6, 4], 1), ([0, 1, 5, 4], 2), ([0, 1, 3, 2], 4)];
    let indices = faces
        .into_iter()
        .flat_map(|(face, step)| [face, face.map(|corner| corner + step)])
        .flat_map(|[a, b, c, d]| [a, b, c, a, c, d])
        .collect();
    let rotation = glam::DQuat::from_axis_angle(glam::DVec3::new(1.0, 2.0, 3.0).normalize(), 0.7);
    let matrix = glam::DMat4::from_quat(rotation).as_mat4();
    let input = BakeInput {
        meshes: vec![BakeMesh {
            positions,
            normals: Vec::new(),
            uv: vec![[0.0; 2]; 8],
            uv2: Vec::new(),
            colors: vec![[1.0; 3]; 8],
            indices,
        }],
        textures: Vec::new(),
        instances: vec![BakeInstance {
            entity: "room".to_owned(),
            mesh: 0,
            world_from_local: matrix.to_cols_array_2d(),
            material: BakeMaterial {
                tint: [1.0; 3],
                base_color: None,
                metallic: 0.0,
                metallic_roughness: None,
                unlit: false,
                cast_shadows: true,
            },
            receiver: None,
        }],
        lights: Vec::new(),
        sky: Sky::None,
    };
    Scene::new(&input).unwrap()
}

/// Points spread over the edges between the walls and over the diagonals within them.
fn points_on_edges(scene: &Scene) -> Vec<Vec3> {
    let mut rng = Pcg::for_ray(1, 2);
    scene
        .triangles
        .iter()
        .flat_map(|triangle| [(0, 1), (1, 2), (2, 0)].map(|edge| (triangle.corners, edge)))
        .flat_map(|(corners, (from, to))| {
            let shares: [f32; 4096] = std::array::from_fn(|_| rng.next_f32());
            shares.map(|share| add(scale(corners[from], 1.0 - share), scale(corners[to], share)))
        })
        .collect()
}

fn toward(from: Vec3, to: Vec3) -> Vec3 {
    normalize(engine_bvh::math::sub(to, from)).unwrap()
}

/// A ray that meets the edge between two triangles hits one of them. Through a gap, the light of a
/// bright sky would get into a closed room.
#[test]
fn no_ray_passes_between_two_triangles() {
    let scene = turned_room();
    let points = points_on_edges(&scene);
    let missed = [[0.0; 3], [0.31, -0.47, 0.83], [-0.9, 0.7, 0.1]].map(|from| {
        let rays = points.iter().map(|&point| toward(from, point));
        let missed = rays.filter(|&direction| scene.closest(from, direction).is_none());
        missed.count()
    });
    assert_eq!(missed, [0; 3], "of {} rays each", points.len());
}

/// A path that hits a wall right at the edge of the next one goes on inside the room.
#[test]
fn no_path_leaves_a_closed_room_at_an_edge() {
    let scene = turned_room();
    let mut rng = Pcg::for_ray(3, 4);
    let mut escaped = 0;
    let points = points_on_edges(&scene);
    for &point in &points {
        let from = [0.31, -0.47, 0.83];
        // A miss here is the subject of the other test.
        let Some(hit) = scene.closest(from, toward(from, point)) else {
            continue;
        };
        for _ in 0..4 {
            let direction = cosine_hemisphere(hit.normal, rng.next_f32(), rng.next_f32());
            escaped += u32::from(scene.closest(hit.position, direction).is_none());
        }
    }
    assert_eq!(escaped, 0, "of {} rays", 4 * points.len());
}
