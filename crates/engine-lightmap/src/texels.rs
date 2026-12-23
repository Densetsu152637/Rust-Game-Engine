//! The covered texels of a region.
//!
//! Rasterisation is conservative: a texel counts as covered when a triangle reaches into its
//! square, not only when it covers the centre. The renderer filters bilinearly
//! (`textureSampleLevel` in `engine-render-pipeline/src/indirect/material.wgsl`), so a point near
//! the rim of a chart also reads texels whose centre lies outside, and a triangle smaller than a
//! texel may cover no centre at all.
use crate::atlas::geometry::{
    Affine, MAX_EDGE, Point, Vector, area_normal, blend, corners, cross2, dot, has_area,
    nearest_on_segment, pick, strip_extent, sub, to_texels, uv_area2,
};
use crate::output::Region;
use crate::types::{BakeInput, BakeMesh};

/// One covered texel of a region, in world space, before the choice of side.
#[derive(Clone, Copy, Debug, PartialEq)]
#[doc(hidden)]
pub struct Texel {
    /// Column and row within the region.
    pub at: [u32; 2],
    /// The triangle that covers the texel.
    pub triangle: u32,
    /// The surface point that the texel stands for.
    pub position: glam::Vec3,
    /// Unit normal, interpolated or of the face.
    pub normal: glam::Vec3,
    /// Unit normal of the face, on the same side as `normal`.
    pub face_normal: glam::Vec3,
}

/// The triangle nearest to the centre of a texel, among those that reach into the texel.
#[derive(Clone, Copy)]
struct Nearest {
    /// In texels, squared; infinite while no triangle was found.
    distance2: f64,
    triangle: u32,
}

/// The covered texels of `region`, row by row from the top.
///
/// A texel stands for the point of the surface whose UV2 is nearest to the texel centre: the
/// centre itself if a triangle covers it, else a point on the rim of a triangle. Of equally near
/// triangles, the one with the lowest index counts. Triangles without an area, in space or in
/// the UV plane, cover nothing.
///
/// The normal is the interpolated vertex normal, transformed as in the renderer. Without one, or
/// where it is zero, it is the winding normal of the face, transformed alike.
///
/// The input and the region should come from a successful [`plan()`](crate::plan()). The list is
/// empty for a region that `plan` never returns: one of an unknown instance or mesh, or with an
/// edge outside 1..=2048.
#[doc(hidden)]
#[must_use]
pub fn texels(input: &BakeInput, region: &Region) -> Vec<Texel> {
    let edges = 1..=MAX_EDGE;
    if !region.size.iter().all(|edge| edges.contains(edge)) {
        return Vec::new();
    }
    let Some(instance) = input.instances.get(region.instance) else {
        return Vec::new();
    };
    let Some(mesh) = input.meshes.get(instance.mesh) else {
        return Vec::new();
    };
    let world = Affine::new(&instance.world_from_local);
    let [width, height] = region.size.map(|edge| edge as usize);
    let nothing = Nearest {
        distance2: f64::INFINITY,
        triangle: 0,
    };
    let mut nearest = vec![nothing; width * height];
    let triangles = u32::try_from(mesh.indices.len() / 3).unwrap_or(u32::MAX);
    for triangle in 0..triangles {
        if let Some(surface) = Surface::new(mesh, &world, triangle, region.size) {
            claim_texels(&mut nearest, region.size, triangle, &surface.uv);
        }
    }
    nearest
        .iter()
        .enumerate()
        .filter(|(_, nearest)| nearest.distance2 < f64::INFINITY)
        .filter_map(|(index, nearest)| {
            let at = [(index % width) as u32, (index / width) as u32];
            let surface = Surface::new(mesh, &world, nearest.triangle, region.size)?;
            Some(surface.texel(at, nearest.triangle))
        })
        .collect()
}

/// Enters `triangle` for every texel that it reaches into and that no other is nearer to.
fn claim_texels(nearest: &mut [Nearest], size: [u32; 2], triangle: u32, uv: &[Point; 3]) {
    let [width, height] = size;
    let rows = uv.map(|corner| corner[1]);
    let top = rows.into_iter().fold(f64::INFINITY, f64::min).floor() as u32;
    let bottom = rows.into_iter().fold(0.0, f64::max).ceil() as u32;
    for row in top..bottom.min(height) {
        let strip = f64::from(row);
        let Some([left, right]) = strip_extent(uv, strip, strip + 1.0) else {
            continue;
        };
        let first = (left.floor() as u32).min(width - 1);
        let end = (right.ceil() as u32).clamp(first + 1, width);
        for column in first..end {
            let (_, distance2) = nearest_point(uv, centre([column, row]));
            let texel = &mut nearest[row as usize * width as usize + column as usize];
            if distance2 < texel.distance2 {
                *texel = Nearest {
                    distance2,
                    triangle,
                };
            }
        }
    }
}

/// The centre of a texel, in texels from the corner of the region.
fn centre(at: [u32; 2]) -> Point {
    at.map(|index| f64::from(index) + 0.5)
}

/// The weights of the corners at the point of a triangle nearest to `point`, and its squared
/// distance. The triangle must have an area.
fn nearest_point(uv: &[Point; 3], point: Point) -> ([f64; 3], f64) {
    let [a, b, c] = *uv;
    let area2 = cross2(sub(b, a), sub(c, a));
    let weights =
        [(b, c), (c, a), (a, b)].map(|(from, to)| cross2(sub(to, from), sub(point, from)) / area2);
    if weights.iter().all(|weight| *weight >= 0.0) {
        return (weights, 0.0);
    }
    [(0, 1), (1, 2), (2, 0)]
        .into_iter()
        .map(|(from, to)| {
            let (share, distance2) = nearest_on_segment(uv[from], uv[to], point);
            let mut weights = [0.0; 3];
            weights[from] = 1.0 - share;
            weights[to] = share;
            (weights, distance2)
        })
        .fold(([1.0, 0.0, 0.0], f64::INFINITY), |best, side| {
            if side.1 < best.1 { side } else { best }
        })
}

/// A triangle that can be lit.
struct Surface {
    /// Corners in the region, in texels.
    uv: [Point; 3],
    /// Corners in world space.
    positions: [Vector; 3],
    /// Unit winding normal, on the side of normals that were authored for the winding.
    face_normal: Vector,
    /// Vertex normals in world space, not of unit length.
    normals: Option<[Vector; 3]>,
}

impl Surface {
    /// `None` if the triangle is not in the mesh or has no area, in space or in the UV plane.
    fn new(mesh: &BakeMesh, world: &Affine, triangle: u32, size: [u32; 2]) -> Option<Self> {
        let corners = corners(mesh, triangle)?;
        let local = pick(&mesh.positions, corners)?;
        let uv = pick(&mesh.uv2, corners)?;
        if uv_area2(uv) == 0.0 || !has_area(local) {
            return None;
        }
        let positions = local.map(|position| world.point(position));
        // A mirroring transform turns the winding around, but not the authored normals.
        let face_normal = area_normal(positions).map(|value| value * world.handedness());
        Some(Self {
            uv: uv.map(|uv| to_texels(uv, size)),
            positions,
            face_normal: unit(face_normal)?,
            normals: pick(&mesh.normals, corners)
                .map(|normals| normals.map(|normal| world.normal(normal))),
        })
    }

    fn texel(&self, at: [u32; 2], triangle: u32) -> Texel {
        let (weights, _) = nearest_point(&self.uv, centre(at));
        let normal = self
            .normals
            .and_then(|normals| unit(blend(normals, weights)))
            .unwrap_or(self.face_normal);
        let side = if dot(self.face_normal, normal) < 0.0 {
            -1.0
        } else {
            1.0
        };
        Texel {
            at,
            triangle,
            position: to_vec3(blend(self.positions, weights)),
            normal: to_vec3(normal),
            face_normal: to_vec3(self.face_normal.map(|value| value * side)),
        }
    }
}

/// The unit vector along `vector`; `None` if it has no direction.
fn unit(vector: Vector) -> Option<Vector> {
    let length2 = dot(vector, vector);
    let length = length2.sqrt();
    (length2 > 0.0 && length2 < f64::INFINITY).then(|| vector.map(|value| value / length))
}

fn to_vec3(vector: Vector) -> glam::Vec3 {
    glam::Vec3::from_array(vector.map(|value| value as f32))
}
