//! The static geometry as one flat tree of world-space triangles.
//!
//! Coordinates are relative to the centre of the static bounds, so a scene far from the origin
//! keeps its precision in `f32`.
use super::fallback::median_split;
use super::input_error;
use super::solid::is_solid;
use crate::atlas::geometry::{
    Affine, Vector, area_normal, blend, corners, cross3, dot, has_area, pick, sub,
};
use crate::error::{LightmapError, Result};
use crate::texels::Texel;
use crate::types::{BakeInput, BakeMesh, BakeSide};
use engine_bvh::math::{Aabb, Vec3, ray_aabb, scale};
use engine_bvh::{BuildError, BvhNode, MAX_BVH_DEPTH, MESH_MAX_LEAF};
use std::ops::ControlFlow;

/// Most triangles of all instances together, each instance counted.
const MAX_TRIANGLES: u64 = 4_000_000;
/// Farthest coordinate from the centre of the scene, in metres. Within it, no product of the ray
/// tests leaves the range of `f32`.
const MAX_HALF_EXTENT: f64 = 1.0e9;
/// How much larger the boxes of the tree are than their content, over the offset of the rays, which
/// is `1e-5 m + 1e-6 h` for the half extent `h` of the scene.
///
/// The box test must not lose a ray that meets a triangle in the box. Let `u = 2^-24`, half the
/// step of `f32` near 1. Along each axis the test computes `(side - origin) * (1 / direction)`,
/// with a relative error of at most `u` from each of the three operations. The side and the origin
/// lie within `h` of the centre, so the point where the ray crosses the side is off by at most
/// `3 u * 2 h = 6 u h`. Moving the side out by the margin rounds it by another `u h`. A margin of
/// `7 u h = 4.2e-7 h` is thus enough, and this one is `5e-7 h + 5e-6 m`. The rest is far more than
/// what was left out: terms of `u^2`, the margin itself, and that a ray starts up to 5 offsets
/// from a surface, `15 u` offsets.
const BOX_MARGIN: f32 = 0.5;
/// Open nodes of a depth-first walk that opens both children: one per level and one more. The
/// fallback tree is far shallower than [`MAX_BVH_DEPTH`].
const STACK: usize = MAX_BVH_DEPTH + 2;

struct Triangle {
    corners: [Vec3; 3],
    /// Index into the instances of the input.
    instance: u32,
    /// Index of the triangle in its mesh.
    index: u32,
}

/// What a ray needs to know of an instance.
struct Placed {
    /// -1 for a mirroring transform, which turns the winding around.
    handedness: f64,
    /// Closed and seen from outside: the inside of the mesh is no place for light.
    solid: bool,
    /// Blocks rays to lights.
    casts_shadows: bool,
}

/// Where a ray meets a surface.
pub(super) struct Hit {
    /// The surface point, moved off the surface towards the side that the ray came from.
    pub(super) position: Vec3,
    /// Unit normal of the face, on the side that the ray came from.
    pub(super) normal: Vec3,
    /// Index into the instances of the input.
    pub(super) instance: usize,
    /// Index of the triangle in its mesh.
    pub(super) triangle: u32,
    /// Weights of the three corners.
    pub(super) weights: [f64; 3],
    /// The ray reached a solid instance from inside.
    pub(super) inside_solid: bool,
}

/// Where the paths of a texel begin.
pub(super) struct Start {
    /// The surface point, moved off the surface.
    pub(super) origin: Vec3,
    /// Unit normal that the light is weighted with.
    pub(super) normal: Vec3,
    /// Unit normal of the face, on the same side.
    pub(super) face_normal: Vec3,
}

pub(super) struct Scene {
    /// Centre of the static bounds in world space.
    centre: Vector,
    /// How far rays start from their surface: more than the rounding error of a hit.
    offset: f32,
    nodes: Vec<BvhNode>,
    /// In the order of the leaves.
    triangles: Vec<Triangle>,
    instances: Vec<Placed>,
    /// Triangles without area, which are left out.
    pub(super) dropped: u64,
}

impl Scene {
    /// Checks every mesh and transform, then builds the tree.
    pub(super) fn new(input: &BakeInput) -> Result<Self> {
        check_geometry(input)?;
        let mut total = 0_u64;
        let (mut low, mut high) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        let mut kept = 0_usize;
        for (_, _, world) in world_triangles(input) {
            total += 1;
            let Some(world) = world else { continue };
            kept += 1;
            for corner in world {
                low = [0, 1, 2].map(|axis| low[axis].min(corner[axis]));
                high = [0, 1, 2].map(|axis| high[axis].max(corner[axis]));
            }
        }
        let centre = if kept > 0 {
            [0, 1, 2].map(|axis| (low[axis] + high[axis]) / 2.0)
        } else {
            [0.0; 3]
        };
        let half_extent = (0..3).fold(0.0, |most: f64, axis| most.max(high[axis] - centre[axis]));
        let mut unordered = Vec::with_capacity(kept);
        for (instance, index, world) in world_triangles(input) {
            let Some(world) = world else { continue };
            let local = world.map(|corner| sub(corner, centre));
            if !local
                .as_flattened()
                .iter()
                .all(|value| value.abs() <= MAX_HALF_EXTENT)
            {
                return Err(input_error(
                    &input.instances[instance].entity,
                    format!("triangle {index} is more than {MAX_HALF_EXTENT} m from the centre"),
                ));
            }
            unordered.push(Triangle {
                corners: local.map(to_f32),
                instance: instance as u32,
                index,
            });
        }
        let offset = (1.0e-5 + 1.0e-6 * half_extent) as f32;
        let (nodes, order) = build_tree(&unordered, offset * BOX_MARGIN)?;
        let mut slots: Vec<Option<Triangle>> = unordered.into_iter().map(Some).collect();
        let triangles: Vec<Triangle> = order
            .iter()
            .filter_map(|&index| slots.get_mut(index as usize)?.take())
            .collect();
        if triangles.len() != kept {
            return Err(LightmapError::Internal("the tree lost a triangle"));
        }
        Ok(Self {
            centre,
            offset,
            nodes,
            triangles,
            instances: place_instances(input),
            dropped: total - kept as u64,
        })
    }

    /// A world-space point in the coordinates of the scene.
    pub(super) fn to_scene(&self, world: [f32; 3]) -> Vec3 {
        to_f32(sub(world.map(f64::from), self.centre))
    }

    /// Where the paths of `texel` begin: on the surface, a little inside the rim of its triangle,
    /// because a texel at the foot of a wall would otherwise lie in the plane of the wall and see
    /// past it.
    pub(super) fn start(&self, input: &BakeInput, instance: usize, texel: &Texel) -> Start {
        let source = input.instances.get(instance);
        let side = match source.and_then(|source| source.receiver) {
            Some(receiver) if receiver.side == BakeSide::Back => -1.0,
            _ => 1.0,
        };
        let face_normal = texel.face_normal.to_array().map(|v| f64::from(v) * side);
        let mut point = sub(texel.position.to_array().map(f64::from), self.centre);
        let triangle = source.and_then(|source| {
            let mesh = input.meshes.get(source.mesh)?;
            let local = pick(&mesh.positions, corners(mesh, texel.triangle)?)?;
            let world = Affine::new(&source.world_from_local);
            Some(local.map(|corner| sub(world.point(corner), self.centre)))
        });
        if let Some(triangle) = triangle {
            // Far from the origin, the `f32` position of the texel is not on the triangle.
            point = self.off_the_rim(nearest_weights(point, triangle), triangle);
        }
        Start {
            origin: to_f32(along(point, face_normal, f64::from(self.offset))),
            normal: scale(texel.normal.to_array(), side as f32),
            face_normal: to_f32(face_normal),
        }
    }

    /// The point of `triangle` with the given weights, moved a little inside its rim. A path that
    /// went on from the rim could begin in the plane of the next wall or behind it, and miss it.
    ///
    /// The distance from an edge is the weight of the opposite corner times the height over that
    /// edge. Every weight `w` becomes `m + w * (1 - sum of all m)`, which is at least `m` and keeps
    /// the sum of the weights at 1. With `m = 4 offsets / height`, the point is at least 4 offsets
    /// from each edge, however thin the triangle. In a triangle with a height below 12 offsets no
    /// point may be that far from all edges; `m` stays at most 1/3, which leaves a third of
    /// the height, and moves the point of a tiny triangle to its centroid.
    fn off_the_rim(&self, weights: [f64; 3], triangle: [Vector; 3]) -> Vector {
        let normal = area_normal(triangle);
        let area2 = dot(normal, normal).sqrt();
        let [a, b, c] = triangle;
        let least = [(b, c), (c, a), (a, b)].map(|(from, to)| {
            let edge = sub(to, from);
            // `min` also turns the 0 / 0 of a triangle without area into 1/3.
            (4.0 * f64::from(self.offset) * dot(edge, edge).sqrt() / area2).min(1.0 / 3.0)
        });
        let rest = 1.0 - least.iter().sum::<f64>();
        blend(
            triangle,
            [0, 1, 2].map(|corner| least[corner] + weights[corner] * rest),
        )
    }

    /// The nearest surface along a ray with a unit `direction`.
    pub(super) fn closest(&self, origin: Vec3, direction: Vec3) -> Option<Hit> {
        let mut nearest = None;
        self.walk(origin, direction, f32::MAX, |index, limit| {
            match meet(origin, direction, self.triangles[index].corners, limit) {
                Some(distance) => {
                    nearest = Some(index);
                    ControlFlow::Continue(distance)
                }
                None => ControlFlow::Continue(limit),
            }
        });
        Some(self.hit(origin, direction, &self.triangles[nearest?]))
    }

    /// Whether something blocks the light that arrives along `direction` from a source at
    /// `distance`. The last bit of the way is free, so a lamp may touch the ceiling.
    pub(super) fn blocks_light(&self, origin: Vec3, direction: Vec3, distance: f32) -> bool {
        let mut blocked = false;
        let reach = distance - 2.0 * self.offset;
        self.walk(origin, direction, reach, |index, limit| {
            let triangle = &self.triangles[index];
            blocked = self.instances[triangle.instance as usize].casts_shadows
                && meet(origin, direction, triangle.corners, limit).is_some();
            if blocked {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(limit)
            }
        });
        blocked
    }

    /// Calls `visit` with every triangle in a box that the ray enters before `limit`, near boxes
    /// first. `visit` gets the limit and returns the new one, or ends the walk.
    fn walk(
        &self,
        origin: Vec3,
        direction: Vec3,
        mut limit: f32,
        mut visit: impl FnMut(usize, f32) -> ControlFlow<(), f32>,
    ) {
        let inverse = direction.map(|value| 1.0 / value);
        let entry =
            |node: &BvhNode, limit: f32| ray_aabb(node.min, node.max, origin, inverse, 0.0, limit);
        let Some(first) = self.nodes.first().and_then(|root| entry(root, limit)) else {
            return;
        };
        let mut open = [(0_u32, first); STACK];
        let mut count = 1;
        while count > 0 {
            count -= 1;
            let (index, entered) = open[count];
            if entered > limit {
                continue;
            }
            let node = &self.nodes[index as usize];
            let first = node.left_or_first;
            if node.count > 0 {
                for triangle in first..first + node.count {
                    match visit(triangle as usize, limit) {
                        ControlFlow::Continue(shorter) => limit = shorter,
                        ControlFlow::Break(()) => return,
                    }
                }
                continue;
            }
            let mut children =
                [first, first + 1].map(|child| (child, entry(&self.nodes[child as usize], limit)));
            // The nearer child goes last and so is opened first.
            if children[0].1 < children[1].1 {
                children.swap(0, 1);
            }
            for (child, entered) in children {
                if let Some(entered) = entered {
                    open[count] = (child, entered);
                    count += 1;
                }
            }
        }
    }

    /// The hit of a ray on `triangle`. [`meet`] returns only the distance, so the weights are
    /// computed here.
    fn hit(&self, origin: Vec3, direction: Vec3, triangle: &Triangle) -> Hit {
        let corners = triangle.corners.map(|corner| corner.map(f64::from));
        let direction = direction.map(f64::from);
        let weights = weights(origin.map(f64::from), direction, corners);
        let winding = area_normal(corners);
        let length = dot(winding, winding).sqrt();
        let towards = dot(winding, direction);
        let normal = if length > 0.0 {
            let facing = if towards > 0.0 { -1.0 } else { 1.0 };
            winding.map(|value| value * (facing / length))
        } else {
            direction.map(|value| -value)
        };
        let placed = &self.instances[triangle.instance as usize];
        let point = self.off_the_rim(weights, corners);
        Hit {
            position: to_f32(along(point, normal, f64::from(self.offset))),
            normal: to_f32(normal),
            instance: triangle.instance as usize,
            triangle: triangle.index,
            weights,
            inside_solid: placed.solid && towards * placed.handedness > 0.0,
        }
    }
}

/// The distance at which a ray meets either face of a triangle, above 0 and up to `limit`.
///
/// No ray passes between two triangles that share an edge, which the `f32` test of `engine_bvh`
/// allows. The side of an edge on which the ray passes is the sign of `direction . (p x q)`, with
/// both ends relative to the origin. For the neighbour, which runs along the edge the other way,
/// the same operations give exactly the opposite number, and a ray through the edge itself counts
/// for both.
fn meet(origin: Vec3, direction: Vec3, corners: [Vec3; 3], limit: f32) -> Option<f32> {
    let origin = origin.map(f64::from);
    let direction = direction.map(f64::from);
    let [a, b, c] = corners.map(|corner| sub(corner.map(f64::from), origin));
    let shares = [(b, c), (c, a), (a, b)].map(|(from, to)| dot(direction, cross3(from, to)));
    let outside =
        shares.iter().any(|share| *share < 0.0) && shares.iter().any(|share| *share > 0.0);
    let whole = shares[0] + shares[1] + shares[2];
    if outside || whole == 0.0 {
        return None;
    }
    let normal = cross3(sub(b, a), sub(c, a));
    let distance = (dot(normal, a) / dot(normal, direction)) as f32;
    (distance > 0.0 && distance <= limit).then_some(distance)
}

/// Barycentric coordinates of the point where a ray meets a triangle, within 0..=1.
fn weights(origin: Vector, direction: Vector, [a, b, c]: [Vector; 3]) -> [f64; 3] {
    let (ab, ac) = (sub(b, a), sub(c, a));
    let across = cross3(direction, ac);
    let determinant = dot(ab, across);
    if determinant == 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let from_a = sub(origin, a);
    let u = (dot(from_a, across) / determinant).clamp(0.0, 1.0);
    let v = (dot(direction, cross3(from_a, ab)) / determinant).clamp(0.0, 1.0 - u);
    [1.0 - u - v, u, v]
}

/// The weights of a point of the triangle near `point`: its projection if that lies within.
fn nearest_weights(point: Vector, triangle: [Vector; 3]) -> [f64; 3] {
    let normal = area_normal(triangle);
    let [a, b, c] = triangle;
    // Each weight is the share of the area between the point and the opposite edge.
    let shares = [(b, c), (c, a), (a, b)]
        .map(|(from, to)| dot(cross3(sub(to, from), sub(point, from)), normal).max(0.0));
    let whole: f64 = shares.into_iter().sum();
    if whole > 0.0 && whole.is_finite() {
        shares.map(|share| share / whole)
    } else {
        [1.0, 0.0, 0.0]
    }
}

fn along(point: Vector, direction: Vector, distance: f64) -> Vector {
    [0, 1, 2].map(|axis| point[axis] + direction[axis] * distance)
}

fn to_f32(vector: Vector) -> Vec3 {
    vector.map(|value| value as f32)
}

/// Every triangle of every instance: instance, index in the mesh and world-space corners, `None`
/// for one without area.
fn world_triangles(
    input: &BakeInput,
) -> impl Iterator<Item = (usize, u32, Option<[Vector; 3]>)> + '_ {
    input
        .instances
        .iter()
        .enumerate()
        .flat_map(|(instance, source)| {
            let mesh = &input.meshes[source.mesh];
            let world = Affine::new(&source.world_from_local);
            (0..(mesh.indices.len() / 3) as u32).map(move |index| {
                let corners = corners(mesh, index)
                    .and_then(|corners| pick(&mesh.positions, corners))
                    .filter(|local| has_area(*local))
                    .map(|local| local.map(|corner| world.point(corner)))
                    .filter(|corners| has_area(*corners));
                (instance, index, corners)
            })
        })
}

fn place_instances(input: &BakeInput) -> Vec<Placed> {
    let mut solid_meshes: Vec<Option<bool>> = vec![None; input.meshes.len()];
    input
        .instances
        .iter()
        .map(|instance| {
            let solid = *solid_meshes[instance.mesh]
                .get_or_insert_with(|| is_solid(&input.meshes[instance.mesh]));
            // A receiver that is baked on its back is a room, whose inside is meant to be seen.
            let room = instance
                .receiver
                .is_some_and(|receiver| receiver.side == BakeSide::Back);
            Placed {
                handedness: Affine::new(&instance.world_from_local).handedness(),
                solid: solid && !room,
                casts_shadows: instance.material.cast_shadows,
            }
        })
        .collect()
}

/// The tree over `triangles` and the order of its leaves. Every box is `margin` larger than its
/// content, so that rounding in the box test loses no hit.
fn build_tree(triangles: &[Triangle], margin: f32) -> Result<(Vec<BvhNode>, Vec<u32>)> {
    let bounds: Vec<Aabb> = triangles
        .iter()
        .map(|triangle| {
            let mut bounds = Aabb::EMPTY;
            for corner in triangle.corners {
                bounds.grow(corner);
            }
            bounds
        })
        .collect();
    let (mut nodes, mut order, mut work) = (Vec::new(), Vec::new(), 0);
    let built = engine_bvh::build(
        &bounds,
        MESH_MAX_LEAF,
        0,
        &mut nodes,
        &mut order,
        &mut work,
        u64::MAX,
    );
    match built {
        Ok(()) => {}
        Err(BuildError::Depth) => (nodes, order) = median_split(&bounds, MESH_MAX_LEAF),
        Err(BuildError::Budget) => {
            return Err(LightmapError::Internal("the tree exceeded its work budget"));
        }
    }
    for node in &mut nodes {
        node.min = node.min.map(|value| value - margin);
        node.max = node.max.map(|value| value + margin);
    }
    Ok((nodes, order))
}

/// Checks the limits, and the mesh and transform of every instance.
fn check_geometry(input: &BakeInput) -> Result<()> {
    let mut checked = vec![false; input.meshes.len()];
    let mut triangles = 0_u64;
    for instance in &input.instances {
        let Some(mesh) = input.meshes.get(instance.mesh) else {
            return Err(input_error(
                &instance.entity,
                format!("there is no mesh {}", instance.mesh),
            ));
        };
        triangles = triangles.saturating_add((mesh.indices.len() / 3) as u64);
        if triangles > MAX_TRIANGLES {
            return Err(LightmapError::Limit {
                what: "static triangles",
                value: triangles,
                max: MAX_TRIANGLES,
            });
        }
        if !std::mem::replace(&mut checked[instance.mesh], true) {
            check_mesh(mesh).map_err(|message| input_error(&instance.entity, message))?;
        }
        let matrix = instance.world_from_local.as_flattened();
        if !matrix.iter().all(|value| value.is_finite()) {
            return Err(input_error(&instance.entity, "the transform is not finite"));
        }
    }
    Ok(())
}

/// Says what is wrong with a mesh. The second UV set concerns receivers only.
fn check_mesh(mesh: &BakeMesh) -> std::result::Result<(), String> {
    let vertices = mesh.positions.len();
    if u32::try_from(vertices).is_err() {
        return Err(format!("{vertices} vertices are more than an index names"));
    }
    if !mesh.indices.len().is_multiple_of(3) {
        let count = mesh.indices.len();
        return Err(format!("{count} vertex indices do not form triangles"));
    }
    if let Some(index) = mesh.indices.iter().find(|&&i| i as usize >= vertices) {
        return Err(format!("vertex index {index} is outside the mesh"));
    }
    let finite = |values: &[f32]| values.iter().all(|value| value.is_finite());
    let lists = [
        ("positions", vertices, finite(mesh.positions.as_flattened())),
        ("UVs", mesh.uv.len(), finite(mesh.uv.as_flattened())),
        (
            "colours",
            mesh.colors.len(),
            finite(mesh.colors.as_flattened()),
        ),
    ];
    for (name, count, finite) in lists {
        if count != vertices {
            return Err(format!("{count} {name} for {vertices} vertices"));
        }
        if !finite {
            return Err(format!("the {name} are not finite"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
