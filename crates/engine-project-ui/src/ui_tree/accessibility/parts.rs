//! Synthetic child nodes: tab headers, dialog buttons and the open dropdown popup.
use super::{
    AccessAction, AccessId, AccessNode, AccessPart, AccessRole,
    build::{Builder, FrameView},
};
use crate::ui_tree::{UiNode, UiWidget, chrome, layout::UiBox};

impl Builder<'_> {
    /// The header nodes of a `Tabs` widget; returns the IDs that were inserted.
    pub(super) fn tab_headers(
        &mut self,
        bounds: &UiBox,
        node: &UiNode,
        parent: &AccessNode,
    ) -> Vec<AccessId> {
        let mut ids = vec![];
        let enabled = !parent.states.disabled;
        if let UiWidget::Tabs {
            labels,
            selected,
            header_height,
            ..
        } = &node.widget
        {
            let cells = chrome::tab_cells(bounds, labels.len(), *header_height);
            for (i, label) in labels.iter().enumerate() {
                let mut tab = AccessNode::new(
                    parent.id.clone().with_part(AccessPart::Tab(i as u32)),
                    AccessRole::Tab,
                );
                tab.name = Some(label.clone());
                tab.bounds = self.scaled(cells.get(i).copied().unwrap_or_default());
                tab.states.selected = Some(i as u32 == *selected);
                tab.states.disabled = !enabled;
                tab.position = Some((i as u32 + 1, labels.len() as u32));
                if enabled {
                    tab.actions.insert(AccessAction::Click);
                }
                let tab_id = tab.id.clone();
                if self.insert(tab) {
                    ids.push(tab_id);
                }
            }
        }
        ids
    }

    /// The footer buttons of a `ModalDialog`; returns the IDs that were inserted.
    pub(super) fn dialog_button_nodes(
        &mut self,
        bounds: &UiBox,
        node: &UiNode,
        parent: &AccessNode,
    ) -> Vec<AccessId> {
        let mut ids = vec![];
        let enabled = !parent.states.disabled;
        if let UiWidget::ModalDialog {
            buttons,
            button_height,
            ..
        } = &node.widget
        {
            let cells = chrome::dialog_buttons(bounds, buttons.len(), *button_height);
            for (i, label) in buttons.iter().enumerate() {
                let mut button = AccessNode::new(
                    parent.id.clone().with_part(AccessPart::Button(i as u32)),
                    AccessRole::Button,
                );
                button.name = Some(label.clone());
                button.bounds = self.scaled(cells.get(i).copied().unwrap_or_default());
                button.states.disabled = !enabled;
                button.position = Some((i as u32 + 1, buttons.len() as u32));
                if enabled {
                    button.actions.insert(AccessAction::Click);
                }
                let button_id = button.id.clone();
                if self.insert(button) {
                    ids.push(button_id);
                }
            }
        }
        ids
    }

    /// The option list of `node` when it is the dropdown whose popup is open;
    /// returns its ID if it was inserted.
    pub(super) fn dropdown_popup(
        &mut self,
        view: &FrameView<'_>,
        node: &UiNode,
        parent: &AccessNode,
    ) -> Option<AccessId> {
        if let UiWidget::Dropdown {
            options, selected, ..
        } = &node.widget
            && let Some((key, popup)) = &self.input.popup
            && key.root == view.id
            && key.node == node.id
        {
            let list_id = parent.id.clone().with_part(AccessPart::Popup);
            let mut list = AccessNode::new(list_id.clone(), AccessRole::ListBox);
            list.bounds = self.scaled(popup.rect);
            list.name = parent.name.clone();
            list.clips_children = true;
            for (i, option) in options.iter().enumerate() {
                let mut item = AccessNode::new(
                    parent.id.clone().with_part(AccessPart::Option(i as u32)),
                    AccessRole::ListBoxOption,
                );
                item.name = Some(option.clone());
                item.bounds = self.scaled(popup.option_rect(i as u32).unwrap_or_default());
                item.states.selected = Some(*selected == Some(i as u32));
                item.position = Some((i as u32 + 1, options.len() as u32));
                item.actions.insert(AccessAction::Click);
                let item_id = item.id.clone();
                if self.insert(item) {
                    list.children.push(item_id);
                }
            }
            if self.insert(list) {
                return Some(list_id);
            }
        }
        None
    }
}
