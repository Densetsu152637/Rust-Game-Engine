//! Finds texels that two parts of a second UV set claim.
use super::geometry::{corners, pick, to_texels};
use crate::error::{LightmapError, Result};
use crate::types::BakeMesh;
use std::cmp::Ordering;
use std::ops::Range;

/// Most rows and columns that all triangles of a bake may span together, each triangle counted
/// alone. Texels that triangles share are visited once per triangle, so without this limit a mesh
/// of millions of region-long slivers would take hours. A mesh with 4 texels per triangle spans
/// about 4 per triangle, 16 M for the largest scene.
const MAX_SPANS: u64 = 1 << 30;

/// Counting stops once the triangles own this many times the texels of the region. Two owners per
/// texel can be legal, more cannot, so an overlap is certain by then.
const MAX_LAYERS: usize = 4;

/// Sub-texel steps of the ownership test. The nearest step is at most 1/131072 texel away, and
/// products of two coordinates of a 2048 texel region stay below 2^56.
const STEPS: i64 = 1 << 16;
const HALF: i64 = STEPS / 2;

/// Who owns the centre of a texel.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Nobody,
    One(u32),
    /// Two triangles that share an edge, as where a chart folds back.
    Neighbours,
    Overlap,
}

impl Owner {
    fn joined_by(self, mesh: &BakeMesh, triangle: u32) -> Self {
        match self {
            Self::Nobody => Self::One(triangle),
            Self::One(other) if share_edge(mesh, other, triangle) => Self::Neighbours,
            // Three triangles can only share edges pairwise and still lie over each other when
            // more than two meet at one edge. That is no surface to light, so it counts too.
            Self::One(_) | Self::Neighbours | Self::Overlap => Self::Overlap,
        }
    }
}

/// The number of texels of a `size` region whose centre two triangles without a common edge own,
/// or more than two triangles.
/// Counts at least one if there is any, and may stop early when the triangles cover the region
/// more than [`MAX_LAYERS`] times.
///
/// `spans` accumulates the work of all calls. The mesh must have passed the checks of `plan`.
pub(super) fn overlapping_texels(
    mesh: &BakeMesh,
    triangles: &[u32],
    size: [u32; 2],
    spans: &mut u64,
) -> Result<u32> {
    let [width, height] = size.map(|edge| edge as usize);
    let mut owners = vec![Owner::Nobody; width * height];
    let mut owned = 0;
    let mut overlapping = 0;
    for &triangle in triangles {
        let Some(uv) = corners(mesh, triangle).and_then(|corners| pick(&mesh.uv2, corners)) else {
            continue;
        };
        let steps = uv.map(|uv| to_texels(uv, size).map(to_steps));
        *spans += span_count(steps);
        if *spans > MAX_SPANS {
            return Err(LightmapError::Limit {
                what: "texel rows and columns spanned by triangles",
                value: *spans,
                max: MAX_SPANS,
            });
        }
        for (row, columns) in owned_rows(steps, size) {
            owned += columns.len();
            for owner in &mut owners[row * width..][columns] {
                let joined = owner.joined_by(mesh, triangle);
                overlapping += u32::from(joined == Owner::Overlap && *owner != Owner::Overlap);
                *owner = joined;
            }
        }
        if owned > MAX_LAYERS * owners.len() {
            break;
        }
    }
    Ok(overlapping)
}

fn to_steps(texels: f64) -> i64 {
    // Exact scaling by a power of two, then a rounding that every platform does alike.
    (texels * STEPS as f64).round() as i64
}

/// Rows and columns that a triangle can touch.
fn span_count(steps: [[i64; 2]; 3]) -> u64 {
    [0, 1]
        .map(|axis| {
            let [a, b, c] = steps.map(|point| point[axis]);
            let texels = a.max(b).max(c) / STEPS - a.min(b).min(c) / STEPS + 1;
            texels.unsigned_abs()
        })
        .iter()
        .sum()
}

/// Whether two triangles have two vertices in common.
fn share_edge(mesh: &BakeMesh, a: u32, b: u32) -> bool {
    let (Some(a), Some(b)) = (corners(mesh, a), corners(mesh, b)) else {
        return false;
    };
    a.iter().filter(|vertex| b.contains(vertex)).count() >= 2
}

/// The rows of texels whose centre the triangle owns, with their columns.
///
/// A centre exactly on an edge belongs to the triangle that also holds the points just right of
/// it and below, as in the fill rule of a rasteriser. Integer arithmetic makes that exact, so the
/// triangles around an edge or a vertex of a flat chart never own the same centre.
fn owned_rows(
    [a, b, c]: [[i64; 2]; 3],
    size: [u32; 2],
) -> impl Iterator<Item = (usize, Range<usize>)> {
    let area2 = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let edges = if area2 < 0 {
        [[a, c], [c, b], [b, a]]
    } else {
        [[a, b], [b, c], [c, a]]
    };
    let [width, height] = size.map(i64::from);
    let top = a[1].min(b[1]).min(c[1]);
    let bottom = a[1].max(b[1]).max(c[1]);
    // Rows whose centre lies between top and bottom; none for a triangle without area.
    let first = -(HALF - top).div_euclid(STEPS);
    let end = (bottom - HALF).div_euclid(STEPS) + 1;
    let rows = if area2 == 0 {
        0..0
    } else {
        first.max(0)..end.min(height)
    };
    rows.filter_map(move |row| Some((row as usize, owned_columns(edges, row, width)?)))
}

/// The columns of `row` whose centre lies on the inner side of all three `edges`.
fn owned_columns(edges: [[[i64; 2]; 2]; 3], row: i64, width: i64) -> Option<Range<usize>> {
    let y = row * STEPS + HALF;
    let (mut first, mut last) = (0, width - 1);
    for [from, to] in edges {
        let [dx, dy] = [to[0] - from[0], to[1] - from[1]];
        // The cross product of the edge and the way to the centre of column i is
        // `at_first - fall * i`. It is positive inside, and 0 on the edge.
        let at_first = dx * (y - from[1]) - dy * (HALF - from[0]);
        let fall = dy * STEPS;
        let owns_edge = dy < 0 || (dy == 0 && dx > 0);
        let room = if owns_edge { at_first } else { at_first - 1 };
        match fall.cmp(&0) {
            Ordering::Greater => last = last.min(room.div_euclid(fall)),
            Ordering::Less => first = first.max(-room.div_euclid(-fall)),
            Ordering::Equal if room < 0 => return None,
            Ordering::Equal => {}
        }
    }
    (first <= last).then(|| first as usize..last as usize + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_span_limit_counts_what_earlier_calls_spanned() {
        let mesh = BakeMesh {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            normals: Vec::new(),
            uv: vec![[0.0; 2]; 3],
            uv2: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            colors: vec![[1.0; 3]; 3],
            indices: vec![0, 1, 2],
        };
        // From 0 to 4 texels, both ends counted, on each axis.
        let triangle_spans = 10;
        let overlapping = |spans: &mut u64| overlapping_texels(&mesh, &[0], [4, 4], spans);

        let mut spans = MAX_SPANS - triangle_spans;
        assert_eq!(overlapping(&mut spans), Ok(0));
        assert_eq!(spans, MAX_SPANS);
        assert!(matches!(
            overlapping(&mut spans),
            Err(LightmapError::Limit { value, max: MAX_SPANS, .. })
                if value == MAX_SPANS + triangle_spans
        ));
    }
}
