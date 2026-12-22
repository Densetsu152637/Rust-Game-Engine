//! Pointer input: hover and tooltips, press, drag, wheel and caret placement.
#![deny(clippy::too_many_lines)]

use super::*;

/// Wheel notch distance in logical pixels.
const WHEEL_STEP: f32 = 40.0;

impl GameUi {
    pub(super) fn hover(
        &mut self,
        roots: &[(String, UiRoot)],
        frame: &Frame,
        pointer: [f32; 2],
        pointer_ok: bool,
        input: &ActionFrame,
        dt: f32,
    ) {
        let in_popup = self.popup.as_ref().is_some_and(|p| {
            frame.find(&p.key).is_some_and(|t| {
                let target = &frame.targets[t];
                popup_geometry(roots, target, p, frame.viewport)
                    .is_some_and(|g| contains(g.rect, pointer))
            })
        });
        self.hovered = (pointer_ok && !in_popup)
            .then(|| frame.hit(pointer))
            .flatten()
            .map(|t| frame.targets[t].key.clone());
        // Tooltip owner: topmost box with a tooltip under the pointer.
        let owner = (pointer_ok && !in_popup)
            .then(|| {
                frame.paint.iter().rev().find_map(|(f, b)| {
                    let rf = &frame.roots[*f];
                    let bounds = &rf.laid.boxes[*b];
                    let (id, root) = &roots[rf.root];
                    let node = &root.tree.nodes[bounds.node];
                    let tooltip = node.tooltip.as_ref()?;
                    (bounds.item.is_none()
                        && contains(bounds.rect, pointer)
                        && contains(bounds.clip, pointer)
                        && frame.box_allowed(*f, bounds.node))
                    .then(|| {
                        (
                            UiInteraction {
                                root: id.clone(),
                                node: node.id.clone(),
                            },
                            tooltip.clone(),
                        )
                    })
                })
            })
            .flatten();
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 1.0)
        } else {
            0.0
        };
        match owner {
            Some((key, tooltip)) if Some(&key) == self.hover_owner.as_ref() => {
                if input.pressed("ui_click") {
                    self.hover_time = 0.0;
                    self.tooltip = None;
                } else {
                    self.hover_time += dt;
                }
                if self.hover_time >= tooltip.delay && !tooltip.text.is_empty() {
                    let at = self.tooltip.as_ref().map_or(pointer, |t| t.at);
                    self.tooltip = Some(TooltipState {
                        key,
                        text: tooltip.text,
                        at,
                    });
                }
            }
            Some((key, _)) => {
                self.hover_owner = Some(key);
                self.hover_time = 0.0;
                self.tooltip = None;
            }
            None => {
                self.hover_owner = None;
                self.hover_time = 0.0;
                self.tooltip = None;
            }
        }
    }

    pub(super) fn press(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        pointer: [f32; 2],
        ctx: &UiTickContext<'_>,
        events: &mut Vec<UiWidgetEvent>,
    ) {
        self.captured = None;
        let Some(t) = frame.hit(pointer) else {
            // Clicks outside an open modal are swallowed and keep its focus.
            if frame.modal.is_none() {
                self.focus = None;
            }
            return;
        };
        let target = &frame.targets[t];
        let key = target.key.clone();
        if target.focusable {
            self.focus = Some(key.clone());
        } else if !matches!(node(roots, target).widget, UiWidget::ScrollView { .. }) {
            self.focus = None;
        }
        self.captured = Some(Capture::Press(key.clone()));
        match &node(roots, target).widget {
            UiWidget::Slider { .. } => {
                self.captured = Some(Capture::Slider(key));
                events.extend(activate(roots, target, Some(pointer), 0));
            }
            UiWidget::TextInput { .. } => {
                self.captured = Some(Capture::Select(key.clone()));
                self.place_caret(roots, target, pointer, ctx, false);
            }
            UiWidget::Dropdown {
                selected, options, ..
            } => {
                if !options.is_empty() {
                    let highlight = selected.unwrap_or(0);
                    self.popup = Some(PopupState {
                        key,
                        highlight,
                        first: highlight,
                    });
                }
            }
            UiWidget::ScrollView { offset, .. } => {
                let offset = *offset;
                self.captured = Some(scroll_capture(roots, target, key, pointer, offset));
            }
            _ => events.extend(click_widget(roots, frame, target, pointer, ctx)),
        }
    }

    pub(super) fn drag(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        pointer: [f32; 2],
        ctx: &UiTickContext<'_>,
        events: &mut Vec<UiWidgetEvent>,
    ) {
        let Some(capture) = self.captured.clone() else {
            return;
        };
        let Some(t) = frame.find(capture.key()) else {
            return;
        };
        let target = &frame.targets[t];
        match capture {
            Capture::Slider(_) => events.extend(activate(roots, target, Some(pointer), 0)),
            Capture::Select(_) => self.place_caret(roots, target, pointer, ctx, true),
            Capture::Drag {
                pointer: start,
                offset,
                ..
            } => {
                let to = [
                    offset[0] - (pointer[0] - start[0]),
                    offset[1] - (pointer[1] - start[1]),
                ];
                events.extend(scroll_to(roots, target, to));
            }
            Capture::Thumb {
                axis,
                pointer: start,
                offset,
                ..
            } => {
                let bars = chrome::scrollbars(&target.bounds, node(roots, target));
                if let Some((track, thumb)) = bars[axis] {
                    let (length, size) = if axis == 1 {
                        (track.height, thumb.height)
                    } else {
                        (track.width, thumb.width)
                    };
                    let travel = (length - size).max(1.0);
                    let mut to = offset;
                    to[axis] +=
                        (pointer[axis] - start[axis]) * target.bounds.scroll_max[axis] / travel;
                    events.extend(scroll_to(roots, target, to));
                }
            }
            Capture::Press(_) => {}
        }
    }

    pub(super) fn wheel(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        pointer: [f32; 2],
        wheel: [f32; 2],
        events: &mut Vec<UiWidgetEvent>,
    ) {
        let delta = [wheel[0] * WHEEL_STEP, -wheel[1] * WHEEL_STEP];
        // Innermost scrollable under the pointer that can still move.
        for t in (0..frame.targets.len()).rev() {
            let target = &frame.targets[t];
            if !frame.allowed(t) || !target.bounds.hit(pointer) {
                continue;
            }
            let max = target.bounds.scroll_max;
            let scroll = target.bounds.scroll;
            let mut to = scroll;
            match &node(roots, target).widget {
                UiWidget::ScrollView { axes, .. } => {
                    if axes.horizontal() && !axes.vertical() {
                        to[0] += if delta[0] != 0.0 { delta[0] } else { delta[1] };
                    } else {
                        to[0] += delta[0];
                        to[1] += delta[1];
                    }
                }
                UiWidget::VirtualList { horizontal, .. } => {
                    let axis = usize::from(!*horizontal);
                    to[axis] += if delta[axis] != 0.0 {
                        delta[axis]
                    } else {
                        delta[1 - axis]
                    };
                }
                _ => continue,
            }
            let to = [to[0].clamp(0.0, max[0]), to[1].clamp(0.0, max[1])];
            if to != scroll {
                events.extend(scroll_to(roots, target, to));
                return;
            }
        }
    }

    fn place_caret(
        &mut self,
        roots: &mut [(String, UiRoot)],
        target: &Target,
        pointer: [f32; 2],
        ctx: &UiTickContext<'_>,
        extend: bool,
    ) {
        let preedit = self
            .preedit
            .as_ref()
            .filter(|(k, _)| *k == target.key)
            .map(|(_, p)| p);
        let index = chrome::input_view(node(roots, target), &target.bounds, ctx.text, preedit)
            .ok()
            .flatten()
            .and_then(|view| view.caret_at(pointer));
        if let Some(index) = index
            && let UiWidget::TextInput { caret, anchor, .. } = &mut node_mut(roots, target).widget
        {
            *caret = index;
            if !extend {
                *anchor = index;
            }
        }
    }
}

/// Drag capture for a press on a scroll view: a scrollbar thumb under the
/// pointer, else the content.
fn scroll_capture(
    roots: &[(String, UiRoot)],
    target: &Target,
    key: UiInteraction,
    pointer: [f32; 2],
    offset: [f32; 2],
) -> Capture {
    let bounds = &target.bounds;
    let bars = chrome::scrollbars(bounds, node(roots, target));
    let thumb = (0..2).find(|axis| bars[*axis].is_some_and(|(track, _)| contains(track, pointer)));
    match thumb {
        Some(axis) => Capture::Thumb {
            key,
            axis,
            pointer,
            offset: bounds.scroll,
        },
        None => Capture::Drag {
            key,
            pointer,
            offset: [
                offset[0].min(bounds.scroll_max[0]),
                offset[1].min(bounds.scroll_max[1]),
            ],
        },
    }
}

/// A press on a widget that acts at once on the part under the pointer: list
/// item, tab, dialog button, rich-text link or the widget itself.
fn click_widget(
    roots: &mut [(String, UiRoot)],
    frame: &Frame,
    target: &Target,
    pointer: [f32; 2],
    ctx: &UiTickContext<'_>,
) -> Option<UiWidgetEvent> {
    let bounds = &target.bounds;
    match &node(roots, target).widget {
        UiWidget::List { .. } => {
            let laid = &frame.roots[target.frame].laid;
            let children = &laid.hierarchy.children[target.node];
            let hit = laid.boxes.iter().find(|b| {
                children.contains(&b.node) && contains(b.rect, pointer) && contains(b.clip, pointer)
            });
            let child = hit.and_then(|b| children.iter().position(|c| *c == b.node))?;
            select(roots, target, child as u32, None)
        }
        UiWidget::VirtualList {
            item_extent,
            item_count,
            horizontal,
            ..
        } => {
            let along = if *horizontal {
                pointer[0] - bounds.content.x + bounds.scroll[0]
            } else {
                pointer[1] - bounds.content.y + bounds.scroll[1]
            };
            let index = (along / item_extent).floor();
            if index >= 0.0 && (index as u32) < *item_count {
                select(roots, target, index as u32, None)
            } else {
                None
            }
        }
        UiWidget::Tabs {
            labels,
            header_height,
            ..
        } => {
            let cells = chrome::tab_cells(bounds, labels.len(), *header_height);
            let i = cells.iter().position(|c| contains(*c, pointer))?;
            select(roots, target, i as u32, None)
        }
        UiWidget::ModalDialog {
            buttons,
            button_height,
            ..
        } => {
            let cells = chrome::dialog_buttons(bounds, buttons.len(), *button_height);
            let i = cells.iter().position(|c| contains(*c, pointer))?;
            close_dialog(roots, target, i as i64)
        }
        UiWidget::RichLabel { .. } => {
            let origin = target.bounds.content;
            let link = link_regions(roots, target, ctx).into_iter().find(|l| {
                contains(
                    Rect {
                        x: l.rect.x + origin.x,
                        y: l.rect.y + origin.y,
                        ..l.rect
                    },
                    pointer,
                )
            })?;
            Some(link_event(roots, target, &link.id))
        }
        _ => activate(roots, target, Some(pointer), 0),
    }
}
