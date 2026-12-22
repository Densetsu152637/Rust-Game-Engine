//! A tree for meshes that the shared builder refuses.
//!
//! The surface area heuristic of `engine_bvh::build` can peel off one triangle per level, and the
//! builder stops at 48 levels to match the stack of the GPU traversal. Splitting at the median
//! halves the count at every level instead: 4,000,000 triangles need 20 levels.
use engine_bvh::BvhNode;
use engine_bvh::math::{Aabb, Vec3, sub};

/// Splits at the median centre along the longest axis until a node holds at most `max_leaf`
/// triangles. Returns the nodes, in the layout of `engine_bvh::build`, and the triangles in the
/// order of the leaves. Equal centres are ordered by index, so the tree depends on nothing else.
pub(super) fn median_split(bounds: &[Aabb], max_leaf: usize) -> (Vec<BvhNode>, Vec<u32>) {
    let centres: Vec<Vec3> = bounds.iter().map(Aabb::centroid).collect();
    let mut order: Vec<u32> = (0..bounds.len() as u32).collect();
    let mut nodes = Vec::new();
    if bounds.is_empty() {
        return (nodes, order);
    }
    nodes.push(BvhNode::default());
    let mut open = vec![(0_usize, 0..bounds.len())];
    while let Some((node, range)) = open.pop() {
        let first = range.start;
        let items = &mut order[range.clone()];
        let (mut content, mut spread) = (Aabb::EMPTY, Aabb::EMPTY);
        for &item in items.iter() {
            content = content.union(&bounds[item as usize]);
            spread.grow(centres[item as usize]);
        }
        let (left_or_first, count) = if items.len() <= max_leaf.max(1) {
            items.sort_unstable();
            (first as u32, items.len() as u32)
        } else {
            let axis = longest_axis(&spread);
            let middle = items.len() / 2;
            items.select_nth_unstable_by(middle, |&a, &b| {
                let [left, right] = [a, b].map(|item| centres[item as usize][axis]);
                left.total_cmp(&right).then(a.cmp(&b))
            });
            let left = nodes.len();
            nodes.extend([BvhNode::default(); 2]);
            open.push((left + 1, first + middle..range.end));
            open.push((left, first..first + middle));
            (left as u32, 0)
        };
        nodes[node] = BvhNode {
            min: content.min,
            left_or_first,
            max: content.max,
            count,
        };
    }
    (nodes, order)
}

fn longest_axis(bounds: &Aabb) -> usize {
    let [x, y, z] = sub(bounds.max, bounds.min);
    if x >= y && x >= z {
        0
    } else if y >= z {
        1
    } else {
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the boxes below `node` and collects its entries. Returns the levels below it.
    fn walk(nodes: &[BvhNode], bounds: &[Aabb], order: &[u32], node: usize) -> (u32, Vec<u32>) {
        let BvhNode {
            min,
            left_or_first,
            max,
            count,
        } = nodes[node];
        let first = left_or_first as usize;
        let (depth, entries) = if count > 0 {
            (0, order[first..first + count as usize].to_vec())
        } else {
            let (left_depth, mut entries) = walk(nodes, bounds, order, first);
            let (right_depth, right) = walk(nodes, bounds, order, first + 1);
            entries.extend(right);
            (1 + left_depth.max(right_depth), entries)
        };
        for &entry in &entries {
            let inner = bounds[entry as usize];
            assert_eq!(inner.union(&Aabb { min, max }), Aabb { min, max });
        }
        (depth, entries)
    }

    #[test]
    fn every_triangle_is_in_one_leaf_and_the_tree_is_shallow() {
        // Every hundredth centre is the same, and the others crowd towards the origin.
        let bounds: Vec<Aabb> = (0..1000_u32)
            .map(|i| {
                let x = if i % 100 == 0 {
                    0.0
                } else {
                    0.9_f32.powi(i as i32)
                };
                Aabb {
                    min: [x, -1.0, 0.0],
                    max: [x + 0.5, 1.0, 0.0],
                }
            })
            .collect();
        let (nodes, order) = median_split(&bounds, 4);
        let (depth, mut entries) = walk(&nodes, &bounds, &order, 0);
        entries.sort_unstable();
        assert_eq!(entries, (0..1000).collect::<Vec<_>>());
        // 1000 / 2^8 is the first quotient below 4.
        assert_eq!(depth, 8);
        assert!(nodes.iter().all(|node| node.count <= 4));
        assert_eq!(median_split(&[], 4), (Vec::new(), Vec::new()));
    }
}
