//! Per-node state flags, the editing target and IME area, and the state needed to
//! draw a root.
use super::*;

impl GameUi {
    /// Recompute per-node flags, the editing target and the IME area.
    pub(super) fn refresh(
        &mut self,
        roots: &[(String, UiRoot)],
        frame: &Frame,
        input: &ActionFrame,
        ctx: &UiTickContext<'_>,
    ) {
        let mut states = BTreeMap::new();
        for rf in &frame.roots {
            let (id, root) = &roots[rf.root];
            for bounds in rf.laid.boxes.iter().filter(|b| b.item.is_none()) {
                let node = &root.tree.nodes[bounds.node];
                let mut flags = UiStateFlags::default();
                if !root.enabled || !bounds.enabled {
                    flags.insert(UiStateFlags::DISABLED);
                }
                match &node.widget {
                    UiWidget::Toggle { checked: true, .. } => flags.insert(UiStateFlags::CHECKED),
                    UiWidget::ModalDialog { open: true, .. } => flags.insert(UiStateFlags::OPEN),
                    _ => {}
                }
                if let Some(parent) = rf.laid.hierarchy.parents[bounds.node]
                    && let UiWidget::List {
                        selected: Some(s), ..
                    } = &root.tree.nodes[parent].widget
                    && rf.laid.hierarchy.children[parent].get(*s as usize) == Some(&bounds.node)
                {
                    flags.insert(UiStateFlags::SELECTED);
                }
                if !flags.is_empty() {
                    states.insert(
                        UiInteraction {
                            root: id.clone(),
                            node: node.id.clone(),
                        },
                        flags,
                    );
                }
            }
        }
        let mut mark = |key: &UiInteraction, flag: UiStateFlags| {
            states.entry(key.clone()).or_default().insert(flag);
        };
        if let Some(key) = &self.hovered {
            mark(key, UiStateFlags::HOVERED);
        }
        if let Some(key) = &self.focus {
            mark(key, UiStateFlags::FOCUSED);
        }
        if let Some(popup) = &self.popup {
            mark(&popup.key, UiStateFlags::OPEN);
        }
        if let Some(capture) = &self.captured
            && input.held("ui_click") | input.pressed("ui_click")
            && self.hovered.as_ref() == Some(capture.key())
        {
            mark(capture.key(), UiStateFlags::PRESSED);
        }
        self.states = states;
        self.editing = None;
        self.ime_area = None;
        if let Some(t) = self.focus.as_ref().and_then(|f| frame.find(f)) {
            let target = &frame.targets[t];
            let node = node(roots, target);
            if matches!(node.widget, UiWidget::TextInput { .. }) {
                self.editing = Some(target.key.clone());
                let preedit = self.preedit.as_ref().map(|(_, p)| p);
                self.ime_area = chrome::input_view(node, &target.bounds, ctx.text, preedit)
                    .ok()
                    .flatten()
                    .map(|v| v.caret);
            }
        }
    }

    /// Interaction state needed to draw one root.
    pub fn render_state(&self, root: &str) -> UiRenderState {
        let mine = |k: &UiInteraction| (k.root == root).then(|| k.node.clone());
        UiRenderState {
            focus: self.focus.as_ref().and_then(mine),
            pressed: self
                .states
                .iter()
                .find(|(k, f)| k.root == root && f.pressed())
                .map(|(k, _)| k.node.clone()),
            popup: self
                .popup
                .as_ref()
                .and_then(|p| mine(&p.key).map(|n| (n, p.highlight, p.first))),
            preedit: self
                .preedit
                .as_ref()
                .and_then(|(k, p)| mine(k).map(|n| (n, p.clone()))),
            tooltip: self
                .tooltip
                .as_ref()
                .and_then(|t| mine(&t.key).map(|n| (n, t.text.clone(), t.at))),
            dialog_choice: self
                .dialog_choice
                .as_ref()
                .and_then(|(k, c)| mine(k).map(|n| (n, *c))),
            ..Default::default()
        }
    }
}
