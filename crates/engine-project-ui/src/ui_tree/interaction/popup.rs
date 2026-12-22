//! Input and geometry of an open dropdown popup.
use super::*;

impl GameUi {
    pub(super) fn popup_input(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        input: &ActionFrame,
        events: &mut Vec<UiWidgetEvent>,
    ) {
        let Some(state) = self.popup.clone() else {
            return;
        };
        let Some(t) = frame.find(&state.key) else {
            self.popup = None;
            return;
        };
        let target = &frame.targets[t];
        let Some(geometry) = popup_geometry(roots, target, &state, frame.viewport) else {
            self.popup = None;
            return;
        };
        let mut state = state;
        let mut choose = None;
        let mut close = false;
        let count = geometry.count;
        if input.pressed("ui_click") {
            self.captured = None;
            match geometry.option_at(input.pointer) {
                Some(index) => choose = Some(index),
                None => close = true,
            }
        }
        if input.wheel[1].is_finite()
            && input.wheel[1] != 0.0
            && contains(geometry.rect, input.pointer)
        {
            let lines = -input.wheel[1].round() as i64;
            state.first =
                (state.first as i64 + lines).clamp(0, (count - geometry.visible) as i64) as u32;
        }
        if count > 0 {
            if input.pressed("ui_down") {
                state.highlight = (state.highlight + 1).min(count - 1);
            }
            if input.pressed("ui_up") {
                state.highlight = state.highlight.saturating_sub(1);
            }
            if input.pressed("ui_down") || input.pressed("ui_up") {
                state.first = Popup {
                    first: state.first,
                    ..geometry
                }
                .reveal(state.highlight);
            }
            if input.pressed("ui_confirm") {
                choose = Some(state.highlight);
            }
        }
        if input.pressed("ui_cancel") {
            close = true;
        }
        if let Some(index) = choose {
            let node = node_mut(roots, target);
            if let UiWidget::Dropdown { selected, .. } = &mut node.widget
                && *selected != Some(index)
            {
                *selected = Some(index);
                let node = &*node;
                events.push(event(target, node, "ui.selection_changed", json!(index)));
            }
            close = true;
        }
        self.popup = (!close).then_some(state);
    }
}

pub(super) fn popup_geometry(
    roots: &[(String, UiRoot)],
    target: &Target,
    state: &PopupState,
    viewport: [u32; 2],
) -> Option<Popup> {
    match &node(roots, target).widget {
        UiWidget::Dropdown {
            options,
            max_visible,
            ..
        } if !options.is_empty() => Some(Popup::new(
            target.bounds.rect,
            options.len(),
            *max_visible,
            state.first,
            viewport,
        )),
        _ => None,
    }
}
