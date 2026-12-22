//! Scrolls the ancestors of a node so that the node is visible.
use super::*;

impl GameUi {
    /// Scroll the scroll views and virtual lists above a node so that its
    /// box is inside their visible area. `false` when the node has no box.
    pub(in crate::ui_tree::interaction) fn scroll_into_view(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        root: &str,
        node_id: &str,
        item: Option<u32>,
        events: &mut Vec<UiWidgetEvent>,
    ) -> bool {
        let Some((f, n)) = locate(roots, frame, root, node_id) else {
            return false;
        };
        let laid = &frame.roots[f].laid;
        let Some(mut rect) = laid
            .boxes
            .iter()
            .find(|b| b.node == n && b.item == item)
            .or_else(|| laid.boxes.iter().find(|b| b.node == n))
            .map(|b| b.rect)
        else {
            return false;
        };
        let ancestors: Vec<usize> = laid.hierarchy.ancestors(n).collect();
        for ancestor in ancestors {
            let (horizontal, vertical) =
                match &roots[frame.roots[f].root].1.tree.nodes[ancestor].widget {
                    UiWidget::ScrollView { axes, .. } => (axes.horizontal(), axes.vertical()),
                    UiWidget::VirtualList { horizontal, .. } => (*horizontal, !*horizontal),
                    _ => continue,
                };
            let Some(bounds) = laid
                .boxes
                .iter()
                .find(|b| b.node == ancestor && b.item == item)
                .or_else(|| {
                    laid.boxes
                        .iter()
                        .find(|b| b.node == ancestor && b.item.is_none())
                })
            else {
                continue;
            };
            let Some(target) = frame
                .targets
                .iter()
                .find(|t| t.frame == f && t.node == ancestor)
            else {
                continue;
            };
            let view = bounds.content;
            let shift = |pos: f32, len: f32, view_pos: f32, view_len: f32| {
                if len > view_len || pos < view_pos {
                    pos - view_pos
                } else if pos + len > view_pos + view_len {
                    pos + len - (view_pos + view_len)
                } else {
                    0.0
                }
            };
            let dx = if horizontal {
                shift(rect.x, rect.width, view.x, view.width)
            } else {
                0.0
            };
            let dy = if vertical {
                shift(rect.y, rect.height, view.y, view.height)
            } else {
                0.0
            };
            if dx == 0.0 && dy == 0.0 {
                continue;
            }
            let max = target.bounds.scroll_max;
            let from = bounds.scroll;
            let to = [
                (from[0] + dx).clamp(0.0, max[0]),
                (from[1] + dy).clamp(0.0, max[1]),
            ];
            events.extend(scroll_to(roots, target, to));
            rect.x -= to[0] - from[0];
            rect.y -= to[1] - from[1];
        }
        true
    }
}
