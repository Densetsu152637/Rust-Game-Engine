//! Plane and space arithmetic of the atlas stages.
//!
//! Everything is `f64` built from `+ - * /`, `sqrt`, comparisons and rounding to whole numbers.
//! IEEE 754 fixes each of these results to the bit, so runs and platforms agree. Do not add
//! `mul_add`, `hypot`, `powf` or trigonometry here.
use crate::types::BakeMesh;

/// Longest edge of a map, and so of a region, in texels.
pub(crate) const MAX_EDGE: u32 = 2048;

pub(crate) type Point = [f64; 2];
pub(crate) type Vector = [f64; 3];

/// The vertex indices of `triangle`; `None` past the end of the index list.
pub(crate) fn corners(mesh: &BakeMesh, triangle: u32) -> Option<[usize; 3]> {
    let first = (triangle as usize).checked_mul(3)?;
    let [a, b, c] = *mesh.indices.get(first..)?.first_chunk::<3>()?;
    Some([a as usize, b as usize, c as usize])
}

/// The attribute `values` at three vertices; `None` if a vertex has no value.
pub(crate) fn pick<const N: usize>(
    values: &[[f32; N]],
    corners: [usize; 3],
) -> Option<[[f64; N]; 3]> {
    let [a, b, c] = corners.map(|vertex| values.get(vertex).map(|value| value.map(f64::from)));
    Some([a?, b?, c?])
}

pub(crate) fn sub<const N: usize>(a: [f64; N], b: [f64; N]) -> [f64; N] {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

pub(crate) fn dot<const N: usize>(a: [f64; N], b: [f64; N]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

pub(crate) fn cross2(a: Point, b: Point) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

pub(crate) fn cross3(a: Vector, b: Vector) -> Vector {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The weighted sum of three corner values.
pub(crate) fn blend(corners: [Vector; 3], weights: [f64; 3]) -> Vector {
    std::array::from_fn(|axis| {
        corners[0][axis] * weights[0]
            + corners[1][axis] * weights[1]
            + corners[2][axis] * weights[2]
    })
}

/// Squared length of the longest side.
fn longest_side2<const N: usize>([a, b, c]: [[f64; N]; 3]) -> f64 {
    [sub(b, a), sub(c, b), sub(a, c)]
        .map(|side| dot(side, side))
        .into_iter()
        .fold(0.0, f64::max)
}

/// Twice the signed area of a triangle in the UV plane.
///
/// Zero when its height is below the spacing of `f32` values near 1. Three points on a line rarely
/// stay exactly on it when they are rounded to `f32`, so such a sliver holds no area on purpose.
pub(crate) fn uv_area2(uv: [Point; 3]) -> f64 {
    let area2 = cross2(sub(uv[1], uv[0]), sub(uv[2], uv[0]));
    if area2.abs() > f64::from(f32::EPSILON) * longest_side2(uv).sqrt() {
        area2
    } else {
        0.0
    }
}

/// Whether a triangle in space has an area: its height is more than rounding error of its
/// longest side. Triangles without one are dropped.
pub(crate) fn has_area(positions: [Vector; 3]) -> bool {
    let normal = area_normal(positions);
    let least = f64::from(f32::EPSILON) * longest_side2(positions);
    dot(normal, normal) > least * least
}

/// The winding normal of a triangle, twice as long as its area.
pub(crate) fn area_normal([a, b, c]: [Vector; 3]) -> Vector {
    cross3(sub(b, a), sub(c, a))
}

/// A UV coordinate in texels from the top left corner of a region of `size` texels.
///
/// The renderer samples `uv2 * scale + offset` (`engine_lightmap_uv` in
/// `engine-render-pipeline/src/wgsl/mesh.wgsl`), with `scale` and `offset` the size and origin of
/// the region as fractions of the map (`Region::binding`). So UV 0 and 1 are the outer edges of
/// the region, not texel centres, and v = 0 is the top row. The centre of texel `i` lies at
/// `i + 0.5`. The product is exact: 24 bits times at most 12.
pub(crate) fn to_texels(uv: Point, size: [u32; 2]) -> Point {
    [uv[0] * f64::from(size[0]), uv[1] * f64::from(size[1])]
}

/// The point of the segment `a`-`b` nearest to `point`: its share of the way from `a` to `b`, and
/// the squared distance.
pub(crate) fn nearest_on_segment(a: Point, b: Point, point: Point) -> (f64, f64) {
    let along = sub(b, a);
    let length2 = dot(along, along);
    let share = if length2 > 0.0 {
        (dot(sub(point, a), along) / length2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let nearest = [a[0] + along[0] * share, a[1] + along[1] * share];
    let offset = sub(point, nearest);
    (share, dot(offset, offset))
}

/// The columns that a convex polygon spans between the heights `top` and `bottom`, both included;
/// `None` if no part of it lies there.
pub(crate) fn strip_extent(polygon: &[Point], top: f64, bottom: f64) -> Option<[f64; 2]> {
    let inside = polygon
        .iter()
        .filter(|point| (top..=bottom).contains(&point[1]))
        .map(|point| point[0]);
    let ends = polygon.iter().zip(polygon.iter().cycle().skip(1));
    let crossings = ends.flat_map(|(a, b)| {
        [top, bottom]
            .into_iter()
            .filter(move |level| (a[1] < *level) != (b[1] < *level))
            .map(move |level| a[0] + (b[0] - a[0]) * ((level - a[1]) / (b[1] - a[1])))
    });
    inside.chain(crossings).fold(None, |extent, x| {
        let [left, right] = extent.unwrap_or([x, x]);
        Some([left.min(x), right.max(x)])
    })
}

/// The affine part of a column-major world matrix.
pub(crate) struct Affine {
    columns: [Vector; 3],
    translation: Vector,
}

impl Affine {
    pub(crate) fn new(matrix: &[[f32; 4]; 4]) -> Self {
        let [x, y, z, translation] = matrix.map(|[x, y, z, _]| [x, y, z].map(f64::from));
        Self {
            columns: [x, y, z],
            translation,
        }
    }

    pub(crate) fn point(&self, local: Vector) -> Vector {
        let moved = blend(self.columns, local);
        std::array::from_fn(|axis| moved[axis] + self.translation[axis])
    }

    /// 1, or -1 for a transform that mirrors.
    pub(crate) fn handedness(&self) -> f64 {
        let [x, y, z] = self.columns;
        if dot(x, cross3(y, z)) < 0.0 {
            -1.0
        } else {
            1.0
        }
    }

    /// Transforms a normal like the renderer does, by the inverse transpose, up to a positive
    /// factor. The cofactors have the same direction and exist for flattening transforms too.
    pub(crate) fn normal(&self, local: Vector) -> Vector {
        let [x, y, z] = self.columns;
        let cofactors = [cross3(y, z), cross3(z, x), cross3(x, y)];
        blend(cofactors, local).map(|value| value * self.handedness())
    }
}
