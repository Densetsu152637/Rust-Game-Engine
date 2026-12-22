//! Per-tick layout of every visible root: input targets, paint order and the
//! active modal dialog.
use super::*;

pub(super) struct Target {
    pub(super) frame: usize,
    pub(super) root: usize,
    pub(super) node: usize,
    pub(super) key: UiInteraction,
    pub(super) bounds: UiBox,
    pub(super) focusable: bool,
    pub(super) tab_index: i32,
}

pub(super) struct RootFrame {
    pub(super) root: usize,
    pub(super) laid: Laid,
}

pub(super) struct Frame {
    pub(super) roots: Vec<RootFrame>,
    pub(super) targets: Vec<Target>,
    /// Global paint order of every box: (frame, box).
    pub(super) paint: Vec<(usize, usize)>,
    /// Target index of the topmost open dialog.
    pub(super) modal: Option<usize>,
    pub(super) viewport: [u32; 2],
}

impl Frame {
    pub(super) fn build(roots: &[(String, UiRoot)], ctx: &UiTickContext<'_>) -> Result<Self> {
        if roots.len() > MAX_UI_ROOTS {
            return Err(invalid("UI exceeds 64 roots"));
        }
        let mut order: Vec<_> = (0..roots.len()).collect();
        order.sort_by(|a, b| {
            (roots[*a].1.layer, &roots[*a].0).cmp(&(roots[*b].1.layer, &roots[*b].0))
        });
        let mut ids = std::collections::BTreeSet::new();
        let mut frames = vec![];
        for index in order {
            let (id, root) = &roots[index];
            if !ids.insert(id) {
                return Err(invalid("Duplicate UI root ID"));
            }
            root.validate()?;
            if root.visible {
                frames.push(RootFrame {
                    root: index,
                    laid: root.tree.laid(ctx.viewport, ctx.text)?,
                });
            }
        }
        let mut paint = vec![];
        for overlay in [false, true] {
            for (f, frame) in frames.iter().enumerate() {
                for (b, bounds) in frame.laid.boxes.iter().enumerate() {
                    if bounds.overlay == overlay {
                        paint.push((f, b));
                    }
                }
            }
        }
        let mut targets = vec![];
        for (f, b) in &paint {
            let frame = &frames[*f];
            let (id, root) = &roots[frame.root];
            let bounds = &frame.laid.boxes[*b];
            let node = &root.tree.nodes[bounds.node];
            let visible = bounds.visible();
            // A focusable widget scrolled out of a scroll view stays a target,
            // so keyboard navigation can reach it (focus then scrolls it into
            // view). It has no visible area, so pointer hits cannot land on it.
            let scrolled_out = node.widget.focusable()
                && node.nav.focusable != Some(false)
                && bounds.rect.width > 0.0
                && bounds.rect.height > 0.0
                && bounds.clip.width > 0.0
                && bounds.clip.height > 0.0
                && frame.laid.hierarchy.ancestors(bounds.node).any(|a| {
                    matches!(
                        root.tree.nodes[a].widget,
                        UiWidget::ScrollView { .. } | UiWidget::VirtualList { .. }
                    )
                });
            if root.enabled
                && bounds.enabled
                && bounds.item.is_none()
                && node.widget.interactive()
                && ((visible.width > 0.0 && visible.height > 0.0) || scrolled_out)
            {
                targets.push(Target {
                    frame: *f,
                    root: frame.root,
                    node: bounds.node,
                    key: UiInteraction {
                        root: id.clone(),
                        node: node.id.clone(),
                    },
                    bounds: bounds.clone(),
                    focusable: node.widget.focusable() && node.nav.focusable != Some(false),
                    tab_index: node.nav.tab_index,
                });
            }
        }
        let modal = targets.iter().rposition(|t| {
            t.bounds.overlay
                && matches!(
                    roots[t.root].1.tree.nodes[t.node].widget,
                    UiWidget::ModalDialog { .. }
                )
        });
        Ok(Self {
            roots: frames,
            targets,
            paint,
            modal,
            viewport: ctx.viewport,
        })
    }

    /// Whether target `t` may receive input while the modal (if any) is open.
    pub(super) fn allowed(&self, t: usize) -> bool {
        let Some(m) = self.modal else {
            return true;
        };
        let (target, modal) = (&self.targets[t], &self.targets[m]);
        target.frame == modal.frame
            && self.roots[modal.frame]
                .laid
                .hierarchy
                .contains(modal.node, target.node)
    }

    pub(super) fn box_allowed(&self, frame: usize, node: usize) -> bool {
        let Some(m) = self.modal else {
            return true;
        };
        let modal = &self.targets[m];
        frame == modal.frame && self.roots[frame].laid.hierarchy.contains(modal.node, node)
    }

    pub(super) fn find(&self, key: &UiInteraction) -> Option<usize> {
        self.targets.iter().position(|t| &t.key == key)
    }

    pub(super) fn hit(&self, point: [f32; 2]) -> Option<usize> {
        (0..self.targets.len())
            .rev()
            .find(|t| self.allowed(*t) && self.targets[*t].bounds.hit(point))
    }
}

pub(super) fn node<'a>(roots: &'a [(String, UiRoot)], target: &Target) -> &'a UiNode {
    &roots[target.root].1.tree.nodes[target.node]
}

pub(super) fn node_mut<'a>(roots: &'a mut [(String, UiRoot)], target: &Target) -> &'a mut UiNode {
    &mut roots[target.root].1.tree.nodes[target.node]
}
