//! Turns the computed taffy layout into [`UiBox`]es in paint order.
use super::{MAX_UI_BOXES, SCROLLBAR, UiBox};
use crate::{
    Error, Result,
    ui::Rect,
    ui_tree::{UiTree, UiWidget, intersection, tree::Hierarchy, virtual_range},
};
use taffy as tf;

pub(super) struct Emitter<'a> {
    pub(super) tree: &'a UiTree,
    pub(super) hierarchy: &'a Hierarchy,
    pub(super) taffy: &'a tf::TaffyTree<usize>,
    pub(super) ids: &'a [Option<tf::NodeId>],
    pub(super) boxes: Vec<UiBox>,
}

impl Emitter<'_> {
    fn layout(&self, index: usize) -> Option<&tf::Layout> {
        self.ids[index].and_then(|id| self.taffy.layout(id).ok())
    }

    pub(super) fn emit(
        &mut self,
        index: usize,
        origin: [f32; 2],
        clip: Rect,
        enabled: bool,
        item: Option<u32>,
        overlay: bool,
    ) -> Result<()> {
        if self.boxes.len() >= MAX_UI_BOXES {
            return Err(Error::new(
                "ui.layout.limit",
                format!("UI layout exceeds {MAX_UI_BOXES} boxes"),
            ));
        }
        let Some(l) = self.layout(index).copied() else {
            return Ok(());
        };
        let node = &self.tree.nodes[index];
        let rect = Rect {
            x: origin[0] + l.location.x + node.style.offset[0],
            y: origin[1] + l.location.y + node.style.offset[1],
            width: l.size.width,
            height: l.size.height,
        };
        let content = Rect {
            x: rect.x + l.padding.left + l.border.left,
            y: rect.y + l.padding.top + l.border.top,
            width: (rect.width - l.padding.left - l.padding.right).max(0.0),
            height: (rect.height - l.padding.top - l.padding.bottom).max(0.0),
        };
        let enabled = enabled && node.enabled;
        let children = &self.hierarchy.children[index];
        let (scroll, scroll_max) = match &node.widget {
            UiWidget::ScrollView { offset, axes, .. } => {
                let mut extent = [0.0_f32; 2];
                for child in children {
                    if let Some(c) = self.layout(*child) {
                        extent[0] = extent[0].max(c.location.x + c.size.width + c.margin.right);
                        extent[1] = extent[1].max(c.location.y + c.size.height + c.margin.bottom);
                    }
                }
                let max = [
                    if axes.horizontal() {
                        (extent[0] + l.padding.right - l.size.width).max(0.0)
                    } else {
                        0.0
                    },
                    if axes.vertical() {
                        (extent[1] + l.padding.bottom - l.size.height).max(0.0)
                    } else {
                        0.0
                    },
                ];
                (
                    [offset[0].clamp(0.0, max[0]), offset[1].clamp(0.0, max[1])],
                    max,
                )
            }
            UiWidget::VirtualList {
                item_count,
                item_extent,
                scroll: offset,
                horizontal,
                ..
            } => {
                let viewport = if *horizontal {
                    content.width
                } else {
                    content.height
                };
                let max = (*item_count as f32 * item_extent - viewport).max(0.0);
                let applied = offset.clamp(0.0, max);
                if *horizontal {
                    ([applied, 0.0], [max, 0.0])
                } else {
                    ([0.0, applied], [0.0, max])
                }
            }
            _ => ([0.0; 2], [0.0; 2]),
        };
        let scrolls = matches!(
            node.widget,
            UiWidget::ScrollView { .. } | UiWidget::VirtualList { .. }
        );
        let child_clip = if scrolls {
            // Children never paint over scroll view chrome (gutters live in padding).
            let gutter = match &node.widget {
                UiWidget::ScrollView {
                    axes,
                    scrollbars: true,
                    ..
                } => [
                    if axes.vertical() { SCROLLBAR } else { 0.0 },
                    if axes.horizontal() { SCROLLBAR } else { 0.0 },
                ],
                _ => [0.0; 2],
            };
            intersection(
                clip,
                Rect {
                    width: (rect.width - gutter[0]).max(0.0),
                    height: (rect.height - gutter[1]).max(0.0),
                    ..rect
                },
            )
        } else if node.style.clip {
            intersection(clip, rect)
        } else {
            clip
        };
        self.boxes.push(UiBox {
            node: index,
            rect,
            content,
            clip,
            enabled,
            item,
            overlay,
            scroll,
            scroll_max,
        });
        let child_origin = [rect.x - scroll[0], rect.y - scroll[1]];
        if let UiWidget::VirtualList {
            item_count,
            item_extent,
            overscan,
            horizontal,
            ..
        } = &node.widget
        {
            let Some(template) = children.first().copied() else {
                return Ok(());
            };
            let (main, viewport) = if *horizontal {
                (scroll[0], content.width)
            } else {
                (scroll[1], content.height)
            };
            for i in virtual_range(*item_count, *item_extent, main, viewport, *overscan) {
                let shift = i as f32 * item_extent;
                let origin = if *horizontal {
                    [child_origin[0] + shift, child_origin[1]]
                } else {
                    [child_origin[0], child_origin[1] + shift]
                };
                self.emit(template, origin, child_clip, enabled, Some(i), overlay)?;
            }
            return Ok(());
        }
        for child in children {
            if !matches!(self.tree.nodes[*child].widget, UiWidget::ModalDialog { .. }) {
                self.emit(*child, child_origin, child_clip, enabled, item, overlay)?;
            }
        }
        Ok(())
    }
}
