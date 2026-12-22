use super::*;
use crate::types::{BakeInstance, BakeMaterial, Sky};
use engine_bvh::math::{add, normalize};
use engine_bvh::rng::{Pcg, cosine_hemisphere};

/// Rooms in metres. The walls of the flat ones are long, thin triangles, near whose sharp ends the
/// way to the centroid runs along the edge and not away from it.
const ROOMS: [Vec3; 4] = [
    [3.6, 2.9, 4.4],
    [10.0, 3.0, 0.03],
    [100.0, 3.0, 0.3],
    [200.0, 50.0, 0.3],
];

/// About a skew axis, so that rounding moves every point to one side of its wall or the other.
fn turn() -> glam::DQuat {
    glam::DQuat::from_axis_angle(glam::DVec3::new(1.0, 2.0, 3.0).normalize(), 0.7)
}

/// A turned, closed box whose 12 triangles share 8 vertices.
fn turned_room(size: Vec3) -> (BakeInput, Scene) {
    let positions = (0..8)
        .map(|corner| [0, 1, 2].map(|axis| [-0.53, 0.47][corner >> axis & 1] * size[axis]))
        .collect();
    // Each face at the low end of an axis, and the one at the high end.
    let faces: [([u32; 4], u32); 3] = [([0, 2, 6, 4], 1), ([0, 1, 5, 4], 2), ([0, 1, 3, 2], 4)];
    let indices = faces
        .into_iter()
        .flat_map(|(face, step)| [face, face.map(|corner| corner + step)])
        .flat_map(|[a, b, c, d]| [a, b, c, a, c, d])
        .collect();
    let matrix = glam::DMat4::from_quat(turn()).as_mat4();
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
    let scene = Scene::new(&input).unwrap();
    (input, scene)
}

/// The point of the room at a share of the way from its centre to each pair of walls. The centre is
/// the origin of the scene.
fn inside(size: Vec3, share: Vec3) -> Vec3 {
    let local = [0, 1, 2].map(|axis| f64::from(size[axis] * share[axis]) / 2.0);
    (turn() * glam::DVec3::from_array(local))
        .as_vec3()
        .to_array()
}

/// Points spread over the edges between the walls and over the diagonals within them, with the
/// triangle of each.
fn points_on_edges(scene: &Scene) -> Vec<(&Triangle, Vec3)> {
    let mut rng = Pcg::for_ray(1, 2);
    let edges = [(0, 1), (1, 2), (2, 0)];
    let edges = scene
        .triangles
        .iter()
        .flat_map(|triangle| edges.map(|edge| (triangle, edge)));
    edges
        .flat_map(|(triangle, (from, to))| {
            let shares: [f32; 4096] = std::array::from_fn(|_| rng.next_f32());
            let [from, to] = [from, to].map(|corner| triangle.corners[corner]);
            shares.map(|share| (triangle, add(scale(from, 1.0 - share), scale(to, share))))
        })
        .collect()
}

fn toward(from: Vec3, to: Vec3) -> Vec3 {
    normalize(engine_bvh::math::sub(to, from)).unwrap()
}

/// How many of 4 random rays from a surface point find no wall.
fn escapes(scene: &Scene, origin: Vec3, normal: Vec3, rng: &mut Pcg) -> usize {
    (0..4)
        .filter(|_| {
            let direction = cosine_hemisphere(normal, rng.next_f32(), rng.next_f32());
            scene.closest(origin, direction).is_none()
        })
        .count()
}

/// A ray that meets the edge between two triangles hits one of them. Through a gap, the light of a
/// bright sky would get into a closed room.
#[test]
fn no_ray_passes_between_two_triangles() {
    let missed = ROOMS.map(|size| {
        let (_, scene) = turned_room(size);
        let points = points_on_edges(&scene);
        [[0.0; 3], [0.17, -0.32, 0.38], [-0.5, 0.48, 0.05]].map(|share| {
            let from = inside(size, share);
            let rays = points.iter().map(|&(_, point)| toward(from, point));
            rays.filter(|&direction| scene.closest(from, direction).is_none())
                .count()
        })
    });
    assert_eq!(missed, [[0; 3]; 4], "of 147456 rays each");
}

/// A path that hits a wall right at the edge of the next one goes on inside the room.
#[test]
fn no_path_leaves_a_closed_room_at_an_edge() {
    let escaped = ROOMS.map(|size| {
        let (_, scene) = turned_room(size);
        let mut rng = Pcg::for_ray(3, 4);
        let from = inside(size, [0.17, -0.32, 0.38]);
        let points = points_on_edges(&scene).into_iter();
        // A miss here is the subject of the other test.
        let hits = points.filter_map(|(_, point)| scene.closest(from, toward(from, point)));
        hits.map(|hit| escapes(&scene, hit.position, hit.normal, &mut rng))
            .sum::<usize>()
    });
    assert_eq!(escaped, [0; 4], "of 589824 rays each");
}

/// The same for the first rays of a texel that stands for a point on the rim of its triangle, as
/// texels at the border of a chart do.
#[test]
fn no_texel_on_the_rim_sees_past_the_next_wall() {
    let escaped = ROOMS.map(|size| {
        let (input, scene) = turned_room(size);
        let mut rng = Pcg::for_ray(5, 6);
        let points = points_on_edges(&scene).into_iter();
        points
            .map(|(triangle, point)| {
                // Into the room, whose centre is the origin.
                let corners = triangle.corners.map(|corner| corner.map(f64::from));
                let normal = area_normal(corners);
                let side = -dot(normal, corners[0]).signum() / dot(normal, normal).sqrt();
                let normal = glam::Vec3::from_array(to_f32(normal.map(|value| value * side)));
                let world = [0, 1, 2].map(|axis| f64::from(point[axis]) + scene.centre[axis]);
                let texel = Texel {
                    at: [0, 0],
                    triangle: triangle.index,
                    position: glam::Vec3::from_array(to_f32(world)),
                    normal,
                    face_normal: normal,
                };
                let start = scene.start(&input, 0, &texel);
                escapes(&scene, start.origin, start.face_normal, &mut rng)
            })
            .sum::<usize>()
    });
    assert_eq!(escaped, [0; 4], "of 589824 rays each");
}
