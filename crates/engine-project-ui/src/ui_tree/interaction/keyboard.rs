//! Keyboard and gamepad input: focus navigation and actions on the focused widget.
#![deny(clippy::too_many_lines)]

use super::*;

/// Directions and confirm pressed this tick that were not spent on navigation.
#[derive(Clone, Copy)]
struct Keys {
    horizontal: i32,
    vertical: i32,
    confirm: bool,
}

impl GameUi {
    /// Move focus; returns true when focus moved (the keys are then spent).
    pub(super) fn navigate(
        &mut self,
        roots: &[(String, UiRoot)],
        frame: &Frame,
        input: &ActionFrame,
    ) -> bool {
        let before = self.focus.clone();
        self.move_focus(roots, frame, input);
        let moved = self.focus != before;
        self.reveal_focus |= moved;
        moved
    }

    fn move_focus(&mut self, roots: &[(String, UiRoot)], frame: &Frame, input: &ActionFrame) {
        let candidates: Vec<usize> = (0..frame.targets.len())
            .filter(|t| frame.targets[*t].focusable && frame.allowed(*t))
            .collect();
        let order: Vec<(i32, usize)> = candidates
            .iter()
            .map(|t| (frame.targets[*t].tab_index, *t))
            .collect();
        let current = self.focus.as_ref().and_then(|f| frame.find(f));
        let next = input.pressed("ui_next");
        let previous = input.pressed("ui_previous");
        if next || previous {
            let position = current.and_then(|c| candidates.iter().position(|t| *t == c));
            if let Some(i) = navigation::tab_step(&order, position, previous && !next) {
                self.focus = Some(frame.targets[candidates[i]].key.clone());
            }
            return;
        }
        let direction = [
            ("ui_up", UiDirection::Up),
            ("ui_down", UiDirection::Down),
            ("ui_left", UiDirection::Left),
            ("ui_right", UiDirection::Right),
        ]
        .into_iter()
        .find(|(action, _)| input.pressed(action))
        .map(|(_, d)| d);
        let Some(direction) = direction else {
            return;
        };
        let Some(current) = current.filter(|c| candidates.contains(c)) else {
            let back = matches!(direction, UiDirection::Up | UiDirection::Left);
            if let Some(i) = navigation::tab_step(&order, None, back) {
                self.focus = Some(frame.targets[candidates[i]].key.clone());
            }
            return;
        };
        let target = &frame.targets[current];
        let node = node(roots, target);
        let children = frame.roots[target.frame].laid.hierarchy.children[target.node].len();
        if consumes(node, direction, children) {
            return;
        }
        if let Some(id) = direction.target(&node.nav)
            && let Some(t) = candidates
                .iter()
                .copied()
                .find(|t| frame.targets[*t].root == target.root && frame.targets[*t].key.node == id)
        {
            self.focus = Some(frame.targets[t].key.clone());
            return;
        }
        let from = target.bounds.visible();
        let others = candidates
            .iter()
            .copied()
            .filter(|t| *t != current)
            .map(|t| (t, frame.targets[t].bounds.visible()));
        if let Some(t) = navigation::spatial(from, others, direction) {
            self.focus = Some(frame.targets[t].key.clone());
        }
    }

    pub(super) fn keyboard(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        input: &ActionFrame,
        navigated: bool,
        ctx: &UiTickContext<'_>,
        events: &mut Vec<UiWidgetEvent>,
    ) {
        if input.pressed("ui_cancel")
            && let Some(m) = frame.modal
        {
            events.extend(close_dialog(roots, &frame.targets[m], -1));
            return;
        }
        let Some(t) = self.focus.as_ref().and_then(|f| frame.find(f)) else {
            return;
        };
        if !frame.allowed(t) {
            return;
        }
        let target = &frame.targets[t];
        let axis = |plus: &str, minus: &str| {
            if navigated {
                0
            } else {
                i32::from(input.pressed(plus)) - i32::from(input.pressed(minus))
            }
        };
        let keys = Keys {
            horizontal: axis("ui_right", "ui_left"),
            vertical: axis("ui_down", "ui_up"),
            confirm: input.pressed("ui_confirm"),
        };
        if input.pressed("ui_cancel")
            && matches!(node(roots, target).widget, UiWidget::TextInput { .. })
        {
            // Gamepad equivalent of the Escape edit key: leave the input.
            self.focus = None;
            self.preedit = None;
            return;
        }
        self.widget_keys(roots, frame, target, keys, ctx, events);
    }

    /// Apply the directions and confirm that the focused widget consumes.
    fn widget_keys(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        target: &Target,
        keys: Keys,
        ctx: &UiTickContext<'_>,
        events: &mut Vec<UiWidgetEvent>,
    ) {
        let Keys {
            horizontal,
            vertical,
            confirm,
        } = keys;
        match node(roots, target).widget.clone() {
            UiWidget::Dropdown {
                selected, options, ..
            } if confirm && !options.is_empty() => {
                let highlight = selected.unwrap_or(0);
                self.popup = Some(PopupState {
                    key: target.key.clone(),
                    highlight,
                    first: highlight,
                });
            }
            UiWidget::Tabs {
                selected, labels, ..
            } if horizontal != 0 => {
                let next = (selected as i64 + horizontal as i64).clamp(0, labels.len() as i64 - 1);
                events.extend(select(roots, target, next as u32, None));
            }
            UiWidget::ModalDialog { buttons, .. } => {
                let choice = self
                    .dialog_choice
                    .as_ref()
                    .filter(|(k, _)| *k == target.key)
                    .map_or(0, |(_, c)| *c);
                if confirm && !buttons.is_empty() {
                    events.extend(close_dialog(roots, target, choice as i64));
                } else if horizontal != 0 && !buttons.is_empty() {
                    let next =
                        (choice as i64 + horizontal as i64).clamp(0, buttons.len() as i64 - 1);
                    self.dialog_choice = Some((target.key.clone(), next as u32));
                }
            }
            UiWidget::List { selected, .. } if vertical != 0 => {
                let count = frame.roots[target.frame].laid.hierarchy.children[target.node].len();
                if let Some(next) = step_selection(selected, vertical, count as u32) {
                    events.extend(select(roots, target, next, None));
                }
            }
            UiWidget::VirtualList {
                selected,
                item_count,
                horizontal: along_x,
                item_extent,
                ..
            } => {
                let delta = if along_x { horizontal } else { vertical };
                if delta != 0
                    && let Some(next) = step_selection(selected, delta, item_count)
                {
                    let b = &target.bounds;
                    let (scroll, viewport) = if along_x {
                        (b.scroll[0], b.content.width)
                    } else {
                        (b.scroll[1], b.content.height)
                    };
                    let start = next as f32 * item_extent;
                    let reveal = if start < scroll {
                        start
                    } else if start + item_extent > scroll + viewport {
                        start + item_extent - viewport
                    } else {
                        scroll
                    };
                    events.extend(select(roots, target, next, Some(reveal)));
                }
            }
            UiWidget::RichLabel { .. } => {
                if confirm && let Some(link) = link_regions(roots, target, ctx).into_iter().next() {
                    events.push(link_event(roots, target, &link.id));
                }
            }
            _ if horizontal != 0 || confirm => {
                events.extend(activate(roots, target, None, horizontal));
            }
            _ => {}
        }
    }
}

/// Whether the focused widget handles a direction itself instead of moving
/// focus. Lists keep vertical keys until their first/last item is selected.
fn consumes(node: &UiNode, direction: UiDirection, children: usize) -> bool {
    let horizontal = matches!(direction, UiDirection::Left | UiDirection::Right);
    let back = matches!(direction, UiDirection::Up | UiDirection::Left);
    let within = |selected: Option<u32>, count: u32| match selected {
        None => !back && count > 0,
        Some(s) if back => s > 0,
        Some(s) => s + 1 < count,
    };
    match &node.widget {
        UiWidget::TextInput { .. } => true,
        UiWidget::Slider { .. } | UiWidget::Tabs { .. } | UiWidget::ModalDialog { .. } => {
            horizontal
        }
        UiWidget::List { selected, .. } => !horizontal && within(*selected, children as u32),
        UiWidget::VirtualList {
            selected,
            item_count,
            horizontal: along_x,
            ..
        } => horizontal == *along_x && within(*selected, *item_count),
        _ => false,
    }
}

fn step_selection(selected: Option<u32>, delta: i32, count: u32) -> Option<u32> {
    if count == 0 {
        return None;
    }
    let next = match selected {
        None => 0,
        Some(s) => (s as i64 + delta as i64).clamp(0, count as i64 - 1) as u32,
    };
    (Some(next) != selected).then_some(next)
}
