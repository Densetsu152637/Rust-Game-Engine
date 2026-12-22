//! The node of one laid-out box and, recursively, its children.
use super::{
    AccessAction, AccessId, AccessNode, AccessRole, AccessScroll, MAX_ACCESS_NAME,
    build::{Builder, FrameView, Slot},
};
use crate::ui_tree::{UiNode, UiWidget, layout::UiBox};

impl Builder<'_> {
    /// Build the subtree of box `b`; the ID of its node, or `None` when the
    /// subtree is hidden or its ID could not be registered.
    pub(super) fn node(&mut self, view: &FrameView<'_>, b: usize, slot: Slot) -> Option<AccessId> {
        let bounds = &view.laid.boxes[b];
        let node = &view.root.tree.nodes[bounds.node];
        // Virtual-list rows are named from their bound per-item text, like drawing.
        let patched;
        let node = match bounds
            .item
            .and_then(|item| view.item_texts?.text(&node.id, item))
        {
            Some(text) => {
                patched = node.with_bound_text(text);
                &patched
            }
            None => node,
        };
        let authored = node.accessibility.as_ref();
        if authored.is_some_and(|a| a.hidden) {
            return None;
        }
        let id = AccessId {
            root: view.id.to_owned(),
            node: node.id.clone(),
            item: bounds.item,
            part: None,
        };
        let mut out = self.widget_node(view, bounds, node, id.clone());
        out.children = self.child_ids(view, bounds, node, &out);
        let authored_role = authored.is_some_and(|a| a.role.is_some());
        self.apply_slot(view, bounds.node, slot, authored_role, &mut out);
        if matches!(
            out.role,
            AccessRole::ListItem | AccessRole::Button | AccessRole::Link
        ) && out.name.is_none()
        {
            out.name = self.content_name(&out.children);
        }
        let inserted = self.insert(out);
        inserted.then_some(id)
    }

    /// The node of a box from its widget and authored metadata, without children.
    fn widget_node(
        &self,
        view: &FrameView<'_>,
        bounds: &UiBox,
        node: &UiNode,
        id: AccessId,
    ) -> AccessNode {
        let mut out = AccessNode::new(id, AccessRole::Group);
        self.describe(view, node, &mut out);
        out.bounds = self.scaled(bounds.rect);
        out.clips_children = node.style.clip
            || matches!(
                node.widget,
                UiWidget::ScrollView { .. } | UiWidget::VirtualList { .. }
            );
        if let Some(a) = &node.accessibility {
            if let Some(label) = &a.label {
                out.name = Some(label.clone());
            }
            if let Some(description) = &a.description {
                out.description = Some(description.clone());
            }
            if let Some(live) = a.live {
                out.live = live;
            }
        }
        if out.name.is_none()
            && let Some(tip) = &node.tooltip
            && !tip.text.is_empty()
        {
            out.name = Some(tip.text.clone());
        } else if out.description.is_none()
            && let Some(tip) = &node.tooltip
            && !tip.text.is_empty()
        {
            out.description = Some(tip.text.clone());
        }
        let enabled = view.root.enabled && bounds.enabled;
        out.states.disabled = !enabled;
        if matches!(out.role, AccessRole::TextInput)
            || matches!(
                out.role,
                AccessRole::MultilineTextInput | AccessRole::PasswordInput
            )
        {
            out.states.read_only = !enabled;
        }
        out.states.focusable =
            enabled && node.widget.focusable() && node.nav.focusable != Some(false);
        if out.states.focusable {
            out.actions.insert(AccessAction::Focus);
        }
        if enabled {
            self.widget_actions(&node.widget, &mut out);
        }
        out.actions.insert(AccessAction::ScrollIntoView);
        out.scroll = match node.widget {
            UiWidget::ScrollView { .. } | UiWidget::VirtualList { .. } => Some(AccessScroll {
                offset: bounds.scroll,
                max: bounds.scroll_max,
            }),
            _ => None,
        };
        out
    }

    /// Insert the children of `parent` (synthetic and laid-out) and return
    /// their IDs in reading order.
    fn child_ids(
        &mut self,
        view: &FrameView<'_>,
        bounds: &UiBox,
        node: &UiNode,
        parent: &AccessNode,
    ) -> Vec<AccessId> {
        let children = self.child_boxes(view, bounds, node);
        let list_size = match &node.widget {
            UiWidget::List { .. } => view.laid.hierarchy.children[bounds.node].len() as u32,
            UiWidget::VirtualList { item_count, .. } => *item_count,
            _ => 0,
        };
        let selected_child = match &node.widget {
            UiWidget::List { selected, .. } | UiWidget::VirtualList { selected, .. } => *selected,
            _ => None,
        };
        let is_tabs = matches!(node.widget, UiWidget::Tabs { .. });
        let mut ids = self.tab_headers(bounds, node, parent);
        for (position, child) in children.iter().enumerate() {
            let child_box = &view.laid.boxes[*child];
            let index = match &node.widget {
                UiWidget::VirtualList { .. } => child_box.item.unwrap_or(position as u32),
                // Position among all children, so hidden siblings keep their index.
                _ => view.laid.hierarchy.children[bounds.node]
                    .iter()
                    .position(|c| *c == child_box.node)
                    .unwrap_or(position) as u32,
            };
            let child_slot = Slot {
                list_item: (list_size > 0).then_some((index + 1, list_size)),
                selected: selected_child == Some(index),
                tab_panel: is_tabs,
            };
            if let Some(child_id) = self.node(view, *child, child_slot) {
                ids.push(child_id);
            }
        }
        ids.extend(self.dialog_button_nodes(bounds, node, parent));
        ids.extend(self.dropdown_popup(view, node, parent));
        ids
    }

    /// Present `out` as the list item or tab panel its parent makes it, unless
    /// a role was authored.
    fn apply_slot(
        &self,
        view: &FrameView<'_>,
        panel: usize,
        slot: Slot,
        authored_role: bool,
        out: &mut AccessNode,
    ) {
        // List items and tab panels are containers presented by their parent.
        if let Some((position, size)) = slot.list_item
            && matches!(
                out.role,
                AccessRole::Group | AccessRole::Label | AccessRole::Image
            )
            && !authored_role
        {
            out.role = AccessRole::ListItem;
            out.position = Some((position, size));
            out.states.selected = Some(slot.selected);
            if !out.states.disabled {
                out.actions.insert(AccessAction::Click);
            }
        }
        if slot.tab_panel && out.role == AccessRole::Group && !authored_role {
            out.role = AccessRole::TabPanel;
            // Named by the selected tab.
            out.name = out.name.take().or_else(|| self.tab_name(view, panel));
        }
    }

    fn tab_name(&self, view: &FrameView<'_>, panel: usize) -> Option<String> {
        let parent = view.laid.hierarchy.parents[panel]?;
        match &view.root.tree.nodes[parent].widget {
            UiWidget::Tabs {
                labels, selected, ..
            } => labels.get(*selected as usize).cloned(),
            _ => None,
        }
    }

    /// Names of the text descendants joined with spaces, bounded.
    fn content_name(&self, children: &[AccessId]) -> Option<String> {
        let mut parts: Vec<&str> = vec![];
        let mut stack: Vec<&AccessId> = children.iter().rev().collect();
        let mut visited = 0;
        while let Some(id) = stack.pop() {
            visited += 1;
            if visited > 256 {
                break;
            }
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            if matches!(
                node.role,
                AccessRole::Label | AccessRole::Heading | AccessRole::Link | AccessRole::Button
            ) && let Some(name) = node.name.as_deref().filter(|n| !n.is_empty())
            {
                parts.push(name);
            } else {
                stack.extend(node.children.iter().rev());
            }
        }
        if parts.is_empty() {
            return None;
        }
        let mut name = parts.join(" ");
        if name.len() > MAX_ACCESS_NAME {
            let mut end = MAX_ACCESS_NAME;
            while !name.is_char_boundary(end) {
                end -= 1;
            }
            name.truncate(end);
        }
        Some(name)
    }

    /// Boxes of the children of `bounds` that belong in the tree.
    fn child_boxes(&self, view: &FrameView<'_>, bounds: &UiBox, node: &UiNode) -> Vec<usize> {
        let children = &view.laid.hierarchy.children[bounds.node];
        match &node.widget {
            UiWidget::VirtualList { .. } => {
                let Some(template) = children.first() else {
                    return vec![];
                };
                view.laid
                    .boxes
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| b.node == *template && b.item.is_some())
                    .map(|(i, _)| i)
                    .collect()
            }
            _ => children
                .iter()
                .filter(|c| {
                    !matches!(
                        view.root.tree.nodes[**c].widget,
                        UiWidget::ModalDialog { .. }
                    )
                })
                .filter_map(|c| view.lookup.get(&(*c, bounds.item)).copied())
                .collect(),
        }
    }
}
