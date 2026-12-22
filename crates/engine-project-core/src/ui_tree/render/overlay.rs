//! The dropdown popup and the tooltip, painted above the tree.
use super::{
    Painter, UI_POPUP_LAYER,
    geometry::{outline, quad},
    painter::TextBatch,
};
use crate::{
    Result,
    content::Mesh,
    ui::Rect,
    ui_tree::{UiTextKind, UiWidget, chrome::Popup, intersection, viewport_rect},
};

impl Painter<'_> {
    pub(super) fn popup(
        &mut self,
        root_key: &str,
        layer_key: u32,
        id: &str,
        highlight: u32,
        first: u32,
    ) -> Result<()> {
        let Some(bounds) = self
            .laid
            .boxes
            .iter()
            .find(|b| b.item.is_none() && self.root.tree.nodes[b.node].id == id)
        else {
            return Ok(());
        };
        let node = &self.root.tree.nodes[bounds.node];
        let UiWidget::Dropdown {
            options,
            max_visible,
            ..
        } = &node.widget
        else {
            return Ok(());
        };
        if options.is_empty() {
            return Ok(());
        }
        let popup = Popup::new(
            bounds.rect,
            options.len(),
            *max_visible,
            first,
            self.viewport,
        );
        let key = format!("game-ui:~p{layer_key:08x}{root_key}!");
        let mut chrome = Mesh::default();
        quad(&mut chrome, popup.rect, node.style.background);
        let mut batch = TextBatch::default();
        for index in popup.first..popup.first + popup.visible {
            let Some(row) = popup.option_rect(index) else {
                continue;
            };
            if index == highlight {
                quad(&mut chrome, row, node.style.accent);
            }
            let option = &options[index as usize];
            if !option.is_empty() && row.width > 8.0 {
                let layout = self.layout_text(node, option, UiTextKind::Plain, None)?;
                batch.add(&layout, [row.x + 4.0, row.y + 4.0], 1.0);
            }
        }
        outline(&mut chrome, popup.rect, node.style.accent, 2.0);
        let clip = intersection(popup.rect, viewport_rect(self.viewport));
        self.push(format!("{key}0"), chrome, None, UI_POPUP_LAYER, clip);
        self.push_text(&format!("{key}1"), batch, UI_POPUP_LAYER, clip);
        Ok(())
    }

    pub(super) fn tooltip(
        &mut self,
        root_key: &str,
        layer_key: u32,
        id: &str,
        tip: &str,
        at: [f32; 2],
    ) -> Result<()> {
        let Some(node) = self.root.tree.nodes.iter().find(|n| n.id == id) else {
            return Ok(());
        };
        let layout = self.layout_text(node, tip, UiTextKind::Plain, Some(240.0))?;
        let size = [layout.metrics.width + 8.0, layout.metrics.height + 8.0];
        let screen = viewport_rect(self.viewport);
        let rect = Rect {
            x: (at[0] + 12.0).min(screen.width - size[0]).max(0.0),
            y: (at[1] + 16.0).min(screen.height - size[1]).max(0.0),
            width: size[0],
            height: size[1],
        };
        let key = format!("game-ui:~t{layer_key:08x}{root_key}!");
        let mut chrome = Mesh::default();
        quad(&mut chrome, rect, [0.05, 0.05, 0.05, 0.95]);
        let mut batch = TextBatch::default();
        batch.add(&layout, [rect.x + 4.0, rect.y + 4.0], 1.0);
        let clip = intersection(rect, screen);
        self.push(format!("{key}0"), chrome, None, UI_POPUP_LAYER, clip);
        self.push_text(&format!("{key}1"), batch, UI_POPUP_LAYER, clip);
        Ok(())
    }
}
