//! Applies queued text events to the focused `TextInput`.
#![deny(clippy::too_many_lines)]

use super::*;

/// What the queued events did to the text input.
#[derive(Default)]
struct TextOutcome {
    changed: bool,
    submitted: bool,
    cancelled: bool,
}

impl GameUi {
    pub(super) fn edit_text(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        ctx: &UiTickContext<'_>,
        events: &mut Vec<UiWidgetEvent>,
    ) {
        let Some(t) = self.focus.as_ref().and_then(|f| frame.find(f)) else {
            return;
        };
        let target = &frame.targets[t];
        if self.queue.is_empty() || !frame.allowed(t) {
            return;
        }
        let Some(TextOutcome {
            changed,
            submitted,
            cancelled,
        }) = self.apply_text_queue(roots, target, ctx)
        else {
            return;
        };
        let node = node(roots, target);
        let UiWidget::TextInput { text: value, .. } = &node.widget else {
            return;
        };
        if changed {
            events.push(event(target, node, "ui.text_changed", json!(value)));
        }
        if submitted {
            events.push(event(target, node, "ui.text_submitted", json!(value)));
        }
        if cancelled {
            self.focus = None;
            self.preedit = None;
        }
    }

    /// Drain the queued events into the `TextInput` at `target`; `None` when the
    /// target is another widget.
    fn apply_text_queue(
        &mut self,
        roots: &mut [(String, UiRoot)],
        target: &Target,
        ctx: &UiTickContext<'_>,
    ) -> Option<TextOutcome> {
        let clipboard = self.clipboard.0.clone();
        let mut result = TextOutcome::default();
        let queue = std::mem::take(&mut self.queue);
        let (font, scale, color) = {
            let style = &node(roots, target).style;
            (style.font.clone(), style.font_scale, style.foreground)
        };
        let width = target.bounds.content.width;
        let spare = MAX_UI_ROOT_TEXT.saturating_sub(roots[target.root].1.tree.text_bytes());
        {
            let node = node_mut(roots, target);
            let UiWidget::TextInput {
                text: value,
                caret,
                anchor,
                max_length,
                multiline,
                password,
                ..
            } = &mut node.widget
            else {
                return None;
            };
            let max_bytes = MAX_UI_TEXT.min(value.len() + spare);
            let mut edit = Edit {
                value,
                caret,
                anchor,
                max_length: *max_length,
                max_bytes,
                multiline: *multiline,
                password: *password,
            };
            for item in &queue {
                match item {
                    UiTextEvent::Preedit(p) => {
                        self.preedit =
                            (!p.text.is_empty()).then(|| (target.key.clone(), p.clone()));
                        continue;
                    }
                    UiTextEvent::Commit(_) => self.preedit = None,
                    _ => {}
                }
                // Wrapped inputs move by visual line when the backend has geometry.
                if let UiTextEvent::Key {
                    key: key @ (UiEditKey::Up | UiEditKey::Down),
                    modifiers,
                } = item
                    && edit.multiline
                    && let Some(to) = chrome::vertical_caret(
                        ctx.text,
                        &font,
                        scale,
                        color,
                        edit.value,
                        *edit.caret,
                        edit.password,
                        width,
                        *key == UiEditKey::Down,
                    )
                {
                    *edit.caret = to;
                    if !modifiers.shift {
                        *edit.anchor = to;
                    }
                    continue;
                }
                let outcome = edit.apply(item, clipboard.as_ref());
                result.changed |= outcome.changed;
                if outcome.submitted {
                    result.submitted = true;
                }
                if outcome.cancelled {
                    result.cancelled = true;
                    break;
                }
            }
        }
        Some(result)
    }
}
