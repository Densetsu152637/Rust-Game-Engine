//! Tree construction from one UI tick.
use super::{AccessId, AccessNode, AccessRole, AccessTree};
use crate::{
    ui::Rect,
    ui_tree::{
        UiInteraction, UiItemTexts, UiRoot, UiWidget, chrome::Popup, layout::Laid, viewport_rect,
    },
};
use std::collections::BTreeMap;

/// Everything the builder reads from one UI tick.
pub(in crate::ui_tree) struct AccessInput<'a> {
    /// The UI roots with their keys, in draw order.
    pub roots: &'a [(String, UiRoot)],
    /// Laid-out visible roots in paint order: (index into `roots`, layout).
    pub frames: Vec<(usize, &'a Laid)>,
    /// The focused node.
    pub focus: Option<&'a UiInteraction>,
    /// The open dropdown popup and its geometry.
    pub popup: Option<(&'a UiInteraction, Popup)>,
    /// The topmost modal dialog: (frame index, node index).
    pub modal: Option<(usize, usize)>,
    /// The (virtual) viewport the roots were laid out in.
    pub viewport: [u32; 2],
    /// UI scale: layout units to window logical pixels.
    pub scale: f32,
    /// Bound per-item texts of virtual-list templates, by root ID.
    pub item_texts: &'a BTreeMap<String, UiItemTexts>,
}

pub(super) struct FrameView<'a> {
    pub(super) id: &'a str,
    pub(super) root: &'a UiRoot,
    pub(super) laid: &'a Laid,
    /// (node, item) -> box index.
    pub(super) lookup: BTreeMap<(usize, Option<u32>), usize>,
    /// Bound per-item texts of this root's virtual-list rows.
    pub(super) item_texts: Option<&'a UiItemTexts>,
}

pub(super) struct Builder<'a> {
    pub(super) input: &'a AccessInput<'a>,
    pub(super) nodes: BTreeMap<AccessId, AccessNode>,
    numeric: BTreeMap<u64, AccessId>,
    dropped: u32,
}

/// How the parent presents this child.
#[derive(Clone, Copy, Default)]
pub(super) struct Slot {
    /// 1-based item position and set size of a list child.
    pub(super) list_item: Option<(u32, u32)>,
    pub(super) selected: bool,
    /// The selected panel of a `Tabs` widget, named by its tab.
    pub(super) tab_panel: bool,
}

impl AccessTree {
    pub(in crate::ui_tree) fn build(input: &AccessInput<'_>) -> Self {
        let mut builder = Builder {
            input,
            nodes: BTreeMap::new(),
            numeric: BTreeMap::new(),
            dropped: 0,
        };
        let mut window = AccessNode::new(AccessId::window(), AccessRole::Window);
        window.states.focusable = true;
        let mut modal_id = None;
        let frames: Vec<usize> = match input.modal {
            Some((frame, _)) => vec![frame],
            None => (0..input.frames.len()).collect(),
        };
        for f in frames {
            let (root_index, laid) = input.frames[f];
            let (id, root) = &input.roots[root_index];
            let view = FrameView {
                id,
                root,
                laid,
                lookup: laid
                    .boxes
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(i, b)| ((b.node, b.item), i))
                    .collect(),
                item_texts: input.item_texts.get(id),
            };
            let mut group = AccessNode::new(AccessId::root_group(id.clone()), AccessRole::Group);
            group.states.disabled = !root.enabled;
            group.bounds = builder.scaled(viewport_rect(input.viewport));
            let mut children = vec![];
            if let Some((_, node)) = input.modal {
                if let Some(b) = view.lookup.get(&(node, None))
                    && let Some(child) = builder.node(&view, *b, Slot::default())
                {
                    modal_id = Some(child.clone());
                    children.push(child);
                }
            } else {
                for r in &laid.hierarchy.roots {
                    if matches!(root.tree.nodes[*r].widget, UiWidget::ModalDialog { .. }) {
                        continue;
                    }
                    if let Some(b) = view.lookup.get(&(*r, None))
                        && let Some(child) = builder.node(&view, *b, Slot::default())
                    {
                        children.push(child);
                    }
                }
                for (b, bounds) in laid.boxes.iter().enumerate() {
                    if bounds.overlay
                        && matches!(
                            root.tree.nodes[bounds.node].widget,
                            UiWidget::ModalDialog { .. }
                        )
                        && let Some(child) = builder.node(&view, b, Slot::default())
                    {
                        children.push(child);
                    }
                }
            }
            group.children = children;
            window.children.push(group.id.clone());
            builder.insert(group);
        }
        let window_id = window.id.clone();
        builder.insert(window);
        let focus = input
            .focus
            .map(|f| AccessId::node(f.root.clone(), f.node.clone()))
            .filter(|f| builder.nodes.contains_key(f))
            .or_else(|| modal_id.clone())
            .unwrap_or_else(AccessId::window);
        let dropped = builder.dropped;
        let mut nodes = builder.nodes;
        // The window's focus is the tree's focus ID, not a node state.
        if !focus.is_window()
            && let Some(node) = nodes.get_mut(&focus)
        {
            node.states.focused = true;
        }
        // Pre-order from the window.
        let mut ordered = Vec::with_capacity(nodes.len());
        let mut stack = vec![window_id];
        while let Some(id) = stack.pop() {
            if let Some(node) = nodes.remove(&id) {
                stack.extend(node.children.iter().rev().cloned());
                ordered.push(node);
            }
        }
        Self::assemble(ordered, focus, modal_id, dropped)
    }
}

impl Builder<'_> {
    pub(super) fn scaled(&self, r: Rect) -> Rect {
        let s = self.input.scale;
        Rect {
            x: r.x * s,
            y: r.y * s,
            width: r.width * s,
            height: r.height * s,
        }
    }

    pub(super) fn insert(&mut self, node: AccessNode) -> bool {
        let numeric = node.id.numeric();
        if self.numeric.get(&numeric).is_some_and(|o| *o != node.id)
            || self.nodes.contains_key(&node.id)
        {
            self.dropped += 1;
            return false;
        }
        self.numeric.insert(numeric, node.id.clone());
        self.nodes.insert(node.id.clone(), node);
        true
    }
}
