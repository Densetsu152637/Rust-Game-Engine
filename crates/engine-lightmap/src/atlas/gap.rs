//! The smallest distance between two charts of a region.
use super::charts::BoundaryEdge;
use super::geometry::{Point, cross2, nearest_on_segment, strip_extent, sub, to_texels};
use crate::types::BakeMesh;

/// Charts closer than this many texels bleed into each other: a bilinear sample at the rim of a
/// chart reads one texel past it, and that texel must not belong to the next chart.
const BLEED_TEXELS: f64 = 2.0;

/// Edge pairs that one plan compares at most, over all receivers. Reached only by meshes with
/// thousands of rims in a few texels. The search of that receiver then reports the smallest gap
/// found until there, and later receivers are not checked.
pub(super) const MAX_COMPARISONS: u64 = 1 << 28;

/// Cell keys count along rows of this many cells. The last cell of a row has the index 1024, so
/// one key per row is never used and a step to the left or right never reaches another row.
const ROW_KEYS: u32 = 1026;

/// The cells right, lower left, below and lower right. With the cell itself, they visit every
/// pair of adjacent cells once.
const FORWARD: [u32; 4] = [1, ROW_KEYS - 1, ROW_KEYS, ROW_KEYS + 1];

/// A cell key, and the index of an edge that passes through the cell.
type Entry = (u32, u32);

/// The gap in texels between the two closest charts of a region of `size` texels, if they are
/// less than 2 texels apart. `comparisons` is what is left of [`MAX_COMPARISONS`]. The edges must
/// come from a mesh whose UV2 lies in 0..=1.
pub(super) fn smallest_gap(
    mesh: &BakeMesh,
    rims: &[BoundaryEdge],
    size: [u32; 2],
    comparisons: &mut u64,
) -> Option<f64> {
    let first = rims.first()?;
    if rims.iter().all(|edge| edge.chart == first.chart) {
        return None;
    }
    let segment = |edge: &BoundaryEdge| {
        edge.vertices
            .map(|vertex| to_texels(mesh.uv2[vertex as usize].map(f64::from), size))
    };
    let entries = cell_entries(rims.iter().map(segment));
    let mut smallest2 = BLEED_TEXELS * BLEED_TEXELS;
    let mut compare = |edge: u32, others: &[Entry]| {
        let allowed = usize::try_from(*comparisons).map_or(others.len(), |c| c.min(others.len()));
        *comparisons -= allowed as u64;
        let edge = &rims[edge as usize];
        for &(_, other) in &others[..allowed] {
            let other = &rims[other as usize];
            if other.chart != edge.chart {
                smallest2 = smallest2.min(distance2(segment(edge), segment(other)));
            }
        }
        // Whether a further search can find a smaller gap.
        *comparisons > 0 && smallest2 > 0.0
    };
    'cells: for group in entries.chunk_by(|a, b| a.0 == b.0) {
        let forward = FORWARD.map(|step| in_cell(&entries, group[0].0 + step));
        for (index, &(_, edge)) in group.iter().enumerate() {
            let mut open = compare(edge, &group[index + 1..]);
            for others in forward {
                open = open && compare(edge, others);
            }
            if !open {
                break 'cells;
            }
        }
    }
    (smallest2 < BLEED_TEXELS * BLEED_TEXELS).then(|| smallest2.sqrt())
}

/// The entries of one cell.
fn in_cell(entries: &[Entry], cell: u32) -> &[Entry] {
    let start = entries.partition_point(|entry| entry.0 < cell);
    let end = entries.partition_point(|entry| entry.0 <= cell);
    &entries[start..end]
}

/// Lists the edges of every cell, sorted by cell. Cells are at least [`BLEED_TEXELS`] wide, so
/// two points closer than that lie in the same or in adjacent cells.
fn cell_entries(segments: impl ExactSizeIterator<Item = [Point; 2]> + Clone) -> Vec<Entry> {
    // Long edges in small cells would need much more memory than the mesh, so cells grow until
    // there are few per edge. One cell of twice the longest region edge holds everything.
    let most = segments.len().saturating_mul(4).saturating_add(1 << 20);
    let mut cell = BLEED_TEXELS;
    while cell < 4096.0
        && segments
            .clone()
            .map(|s| cells_spanned(s, cell))
            .sum::<usize>()
            > most
    {
        cell *= 2.0;
    }
    let mut entries: Vec<Entry> = segments
        .enumerate()
        .flat_map(|(edge, segment)| cells(segment, cell).map(move |key| (key, edge as u32)))
        .collect();
    entries.sort_unstable();
    entries
}

fn cell_index(texels: f64, cell: f64) -> u32 {
    ((texels / cell).floor() as u32).min(ROW_KEYS - 2)
}

/// At least the number of cells that a segment passes through.
fn cells_spanned([a, b]: [Point; 2], cell: f64) -> usize {
    [0, 1]
        .map(|axis| cell_index(a[axis], cell).abs_diff(cell_index(b[axis], cell)) as usize + 1)
        .iter()
        .sum()
}

/// The keys of the cells that a segment passes through.
fn cells(segment: [Point; 2], cell: f64) -> impl Iterator<Item = u32> {
    let [from, to] = segment.map(|end| cell_index(end[1], cell));
    (from.min(to)..=from.max(to)).flat_map(move |row| {
        let top = f64::from(row) * cell;
        let columns = strip_extent(&segment, top, top + cell)
            .map(|extent| extent.map(|x| cell_index(x, cell)))
            .map_or(0..0, |[left, right]| left..right + 1);
        columns.map(move |column| row * ROW_KEYS + column)
    })
}

/// The squared distance between two segments.
fn distance2(a: [Point; 2], b: [Point; 2]) -> f64 {
    let sides = |[from, to]: [Point; 2], points: [Point; 2]| {
        points.map(|point| cross2(sub(to, from), sub(point, from)))
    };
    let split =
        |[first, second]: [f64; 2]| (first < 0.0 && second > 0.0) || (first > 0.0 && second < 0.0);
    if split(sides(a, b)) && split(sides(b, a)) {
        return 0.0;
    }
    // Segments that do not cross are closest at an end of one of them.
    [(a, b[0]), (a, b[1]), (b, a[0]), (b, a[1])]
        .map(|([from, to], point)| nearest_on_segment(from, to, point).1)
        .into_iter()
        .fold(f64::INFINITY, f64::min)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receiver_after_the_last_comparison_is_not_checked() {
        // Two vertical rims at the columns 2 and 3 of an 8 texel region.
        let mesh = BakeMesh {
            positions: vec![[0.0; 3]; 4],
            normals: Vec::new(),
            uv: vec![[0.0; 2]; 4],
            uv2: vec![[0.25, 0.25], [0.25, 0.75], [0.375, 0.25], [0.375, 0.75]],
            colors: vec![[1.0; 3]; 4],
            indices: Vec::new(),
        };
        let rims =
            [([0, 1], 0), ([2, 3], 1)].map(|(vertices, chart)| BoundaryEdge { vertices, chart });
        let mut comparisons = 1;
        let mut search = || smallest_gap(&mesh, &rims, [8, 8], &mut comparisons);
        assert_eq!(search(), Some(1.0));
        assert_eq!(search(), None);
    }
}
