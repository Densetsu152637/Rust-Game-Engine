//! Painting one laid-out node: background, widget chrome, selection, text and
//! focus ring, emitted in that layering.
use super::{
    Painter,
    geometry::{fit_image, nine_slice, outline, quad, textured},
    painter::{PaintTransform, TextBatch},
};
use crate::{
    Result,
    content::{Mesh, Texture},
    ui::Rect,
    ui_tree::{
        UiBox, UiNode, UiTextKind, UiWidget, chrome, intersection,
        layout::{DROPDOWN_ARROW, TOGGLE_INDENT, display_text},
    },
};
use std::sync::Arc;

/// The node being painted: its bound content, its box and its opacity.
#[derive(Clone, Copy)]
struct NodeFrame<'n> {
    node: &'n UiNode,
    bounds: &'n UiBox,
    alpha: f32,
}

/// The meshes of one node, collected before they are pushed in layer order.
#[derive(Default)]
struct NodeParts {
    chrome: Mesh,
    top: Mesh,
    batch: TextBatch,
    image: Option<(Mesh, Arc<Texture>)>,
    inline: Vec<(Arc<Texture>, Mesh)>,
}

impl Painter<'_> {
    pub(super) fn node(&mut self, key: &str, layer: i32, bounds: &UiBox) -> Result<()> {
        let node = &self.root.tree.nodes[bounds.node];
        self.latest[bounds.node] = Some(bounds.rect);
        // Virtual-list replicas show their bound per-item text.
        let patched;
        let node = match bounds
            .item
            .and_then(|item| self.state.item_texts.text(&node.id, item))
        {
            Some(text) => {
                patched = node.with_bound_text(text);
                &patched
            }
            None => node,
        };
        let clip = bounds.visible();
        if clip.width <= 0.0 || clip.height <= 0.0 {
            return Ok(());
        }
        let (opacity, xf) = self.paint_inheritance(bounds.node);
        if opacity <= 0.0 {
            return Ok(());
        }
        self.xf = xf;
        let style = &node.style;
        let enabled = self.root.enabled && bounds.enabled;
        let alpha = (if enabled { 1.0 } else { 0.5 }) * opacity;
        let focused = enabled
            && bounds.item.is_none()
            && self.state.focus.as_deref() == Some(node.id.as_str());
        let pressed =
            bounds.item.is_none() && self.state.pressed.as_deref() == Some(node.id.as_str());
        let frame = NodeFrame {
            node,
            bounds,
            alpha,
        };
        let mut parts = NodeParts::default();
        let mut background = style.background;
        if pressed && !self.state.themed {
            for c in &mut background[..3] {
                *c *= 0.8;
            }
        }
        if !matches!(node.widget, UiWidget::NineSlice { .. }) {
            quad(&mut parts.chrome, bounds.rect, background);
        }
        self.widget_chrome(frame, &mut parts)?;
        self.selection_highlight(bounds, &mut parts.top);
        self.node_text(frame, focused, &mut parts)?;
        if focused {
            self.focus_ring(bounds.rect, style.accent, &mut parts.chrome);
        }
        self.emit(key, layer, clip, bounds.content, alpha, parts);
        self.xf = PaintTransform::IDENTITY;
        Ok(())
    }

    /// Widget-specific chrome, images and the labels of tabs and dialogs.
    fn widget_chrome(&self, frame: NodeFrame<'_>, parts: &mut NodeParts) -> Result<()> {
        let NodeFrame { node, bounds, .. } = frame;
        let style = &node.style;
        let inner = bounds.content;
        match &node.widget {
            UiWidget::Toggle { checked: true, .. } => {
                let size = inner.height.min(12.0).min(inner.width);
                quad(
                    &mut parts.chrome,
                    Rect {
                        width: size,
                        height: size,
                        ..inner
                    },
                    style.accent,
                );
            }
            UiWidget::Slider {
                value, min, max, ..
            }
            | UiWidget::Progress { value, min, max } => {
                let ratio = (*value - *min) / (*max - *min);
                quad(
                    &mut parts.chrome,
                    Rect {
                        width: inner.width * ratio,
                        ..inner
                    },
                    style.accent,
                );
                if matches!(node.widget, UiWidget::Slider { .. }) {
                    let knob = 4.0_f32.min(inner.width);
                    quad(
                        &mut parts.chrome,
                        Rect {
                            x: inner.x + (inner.width - knob) * ratio,
                            width: knob,
                            ..inner
                        },
                        style.foreground,
                    );
                }
            }
            UiWidget::Image { .. } | UiWidget::NineSlice { .. } => {
                parts.image = self.image_mesh(frame)?;
            }
            UiWidget::Dropdown { .. } => {
                let size = 8.0_f32.min(inner.width).min(inner.height);
                quad(
                    &mut parts.chrome,
                    Rect {
                        x: inner.x + inner.width - DROPDOWN_ARROW / 2.0 - size / 2.0,
                        y: inner.y + (inner.height - size) / 2.0,
                        width: size,
                        height: size,
                    },
                    style.accent,
                );
            }
            UiWidget::ScrollView { .. } => {
                for (track, thumb) in chrome::scrollbars(bounds, node).into_iter().flatten() {
                    let mut faint = style.foreground;
                    faint[3] *= 0.15;
                    quad(&mut parts.chrome, track, faint);
                    quad(&mut parts.chrome, thumb, style.accent);
                }
            }
            UiWidget::Tabs { .. } => self.tab_headers(frame, parts)?,
            UiWidget::ModalDialog { .. } => self.dialog_chrome(frame, parts)?,
            _ => {}
        }
        Ok(())
    }

    /// The mesh and texture of an image or nine-slice widget.
    fn image_mesh(&self, frame: NodeFrame<'_>) -> Result<Option<(Mesh, Arc<Texture>)>> {
        let NodeFrame { node, bounds, .. } = frame;
        let inner = bounds.content;
        let mut image = None;
        match &node.widget {
            UiWidget::Image {
                texture,
                uv,
                tint,
                fit,
            } => {
                let page = self.texture(texture)?;
                let (rect, uv) = fit_image(inner, &page, *uv, *fit);
                let mut mesh = Mesh::default();
                textured(&mut mesh, rect, uv, *tint);
                image = Some((mesh, page));
            }
            UiWidget::NineSlice {
                texture,
                slices,
                border,
                center,
                tint,
            } => {
                let page = self.texture(texture)?;
                let mut mesh = Mesh::default();
                nine_slice(
                    &mut mesh,
                    bounds.rect,
                    &page,
                    *slices,
                    border.unwrap_or(*slices),
                    *center,
                    *tint,
                );
                image = Some((mesh, page));
            }
            _ => {}
        }
        Ok(image)
    }

    fn tab_headers(&self, frame: NodeFrame<'_>, parts: &mut NodeParts) -> Result<()> {
        let NodeFrame {
            node,
            bounds,
            alpha,
        } = frame;
        let style = &node.style;
        let UiWidget::Tabs {
            labels,
            selected,
            header_height,
            ..
        } = &node.widget
        else {
            return Ok(());
        };
        for (i, cell) in chrome::tab_cells(bounds, labels.len(), *header_height)
            .into_iter()
            .enumerate()
        {
            if i == *selected as usize {
                quad(&mut parts.chrome, cell, style.accent);
            }
            if !labels[i].is_empty() && cell.width > 8.0 {
                let layout =
                    self.layout_text(node, &labels[i], UiTextKind::Plain, Some(cell.width - 8.0))?;
                parts
                    .batch
                    .add(&layout, [cell.x + 4.0, cell.y + 4.0], alpha);
            }
        }
        Ok(())
    }

    fn dialog_chrome(&self, frame: NodeFrame<'_>, parts: &mut NodeParts) -> Result<()> {
        let NodeFrame {
            node,
            bounds,
            alpha,
        } = frame;
        let style = &node.style;
        let UiWidget::ModalDialog {
            title,
            buttons,
            title_height,
            button_height,
            ..
        } = &node.widget
        else {
            return Ok(());
        };
        let bar = chrome::dialog_title(bounds, *title_height);
        quad(&mut parts.chrome, bar, style.accent);
        if !title.is_empty() && bar.width > 8.0 {
            let layout = self.layout_text(node, title, UiTextKind::Plain, Some(bar.width - 8.0))?;
            parts.batch.add(&layout, [bar.x + 4.0, bar.y + 4.0], alpha);
        }
        let choice = self
            .state
            .dialog_choice
            .as_ref()
            .filter(|(n, _)| *n == node.id)
            .map(|(_, c)| *c as usize);
        for (i, cell) in chrome::dialog_buttons(bounds, buttons.len(), *button_height)
            .into_iter()
            .enumerate()
        {
            let mut fill = style.accent;
            fill[3] *= 0.6;
            quad(&mut parts.chrome, cell, fill);
            if choice == Some(i) {
                outline(&mut parts.top, cell, style.foreground, 2.0);
            }
            if !buttons[i].is_empty() && cell.width > 8.0 {
                let layout =
                    self.layout_text(node, &buttons[i], UiTextKind::Plain, Some(cell.width - 8.0))?;
                parts
                    .batch
                    .add(&layout, [cell.x + 4.0, cell.y + 4.0], alpha);
            }
        }
        Ok(())
    }

    /// Selection highlight of list items and virtual-list replicas.
    fn selection_highlight(&self, bounds: &UiBox, top: &mut Mesh) {
        if let Some(parent) = self.laid.hierarchy.parents[bounds.node] {
            let selected = match &self.root.tree.nodes[parent].widget {
                UiWidget::List {
                    selected: Some(s), ..
                } => self.laid.hierarchy.children[parent].get(*s as usize) == Some(&bounds.node),
                UiWidget::VirtualList { selected, .. } => {
                    selected.is_some() && bounds.item == *selected
                }
                _ => false,
            };
            if selected {
                outline(
                    top,
                    bounds.rect,
                    self.root.tree.nodes[parent].style.accent,
                    2.0,
                );
            }
        }
    }

    /// The node's own text: the editable view of a text input, else its label
    /// and inline images.
    fn node_text(&self, frame: NodeFrame<'_>, focused: bool, parts: &mut NodeParts) -> Result<()> {
        let NodeFrame {
            node,
            bounds,
            alpha,
        } = frame;
        let style = &node.style;
        let inner = bounds.content;
        if let UiWidget::TextInput { .. } = &node.widget {
            let preedit = self
                .state
                .preedit
                .as_ref()
                .filter(|(n, _)| *n == node.id)
                .map(|(_, p)| p);
            if let Some(view) = chrome::input_view(node, bounds, self.text, preedit)? {
                let mut selection = style.accent;
                selection[3] *= 0.4;
                for rect in &view.selection {
                    quad(&mut parts.chrome, *rect, selection);
                }
                for rect in &view.preedit {
                    quad(&mut parts.top, *rect, style.foreground);
                }
                if focused {
                    quad(&mut parts.top, view.caret, style.foreground);
                }
                let fade = if view.placeholder { 0.5 } else { 1.0 };
                parts.batch.add(&view.layout, view.origin, alpha * fade);
            }
        } else if let Some((content, kind, indent, _)) =
            display_text(node).filter(|t| !t.0.is_empty())
        {
            let indent = if matches!(node.widget, UiWidget::Toggle { .. }) {
                TOGGLE_INDENT.min(inner.width)
            } else {
                indent.min(inner.width)
            };
            let width = inner.width - indent;
            if width > 0.0 && inner.height > 0.0 {
                let wraps = !matches!(node.widget, UiWidget::Dropdown { .. });
                let layout = self.layout_text(node, &content, kind, wraps.then_some(width))?;
                let origin_x = if matches!(node.widget, UiWidget::Toggle { .. }) {
                    inner.x + indent
                } else {
                    inner.x
                };
                parts.batch.add(&layout, [origin_x, inner.y], alpha);
                parts.inline = self.inline_images(&layout, [origin_x, inner.y], alpha)?;
            }
        }
        Ok(())
    }

    /// Focus ring, in the accent colour or as a light ring inside a dark one.
    fn focus_ring(&self, rect: Rect, accent: [f32; 4], chrome: &mut Mesh) {
        let thickness = if self.state.focus_thickness > 0.0 {
            self.state.focus_thickness
        } else {
            2.0
        };
        if self.state.focus_contrast {
            outline(chrome, rect, [1.0, 1.0, 1.0, 1.0], thickness);
            let inset = Rect {
                x: rect.x + thickness,
                y: rect.y + thickness,
                width: (rect.width - 2.0 * thickness).max(0.0),
                height: (rect.height - 2.0 * thickness).max(0.0),
            };
            outline(chrome, inset, [0.0, 0.0, 0.0, 1.0], thickness);
        } else {
            outline(chrome, rect, accent, thickness);
        }
    }

    /// Fade and push the node's meshes, back to front.
    fn emit(
        &mut self,
        key: &str,
        layer: i32,
        clip: Rect,
        content: Rect,
        alpha: f32,
        parts: NodeParts,
    ) {
        let NodeParts {
            mut chrome,
            mut top,
            batch,
            image,
            inline,
        } = parts;
        let text_clip = intersection(content, clip);
        for mesh in [&mut chrome, &mut top] {
            for v in &mut mesh.vertices {
                v.color[3] *= alpha;
            }
        }
        self.push(format!("{key}:0"), chrome, None, layer, clip);
        if let Some((mut mesh, page)) = image {
            for v in &mut mesh.vertices {
                v.color[3] *= alpha;
            }
            self.push(format!("{key}:1"), mesh, Some(page), layer, clip);
        }
        self.push_text(key, batch, layer, text_clip);
        for (index, (page, mesh)) in inline.into_iter().enumerate() {
            self.push(
                format!("{key}:2~{index:03}"),
                mesh,
                Some(page),
                layer,
                text_clip,
            );
        }
        self.push(format!("{key}:3"), top, None, layer, clip);
    }
}
