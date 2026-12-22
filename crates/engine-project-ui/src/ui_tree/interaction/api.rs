//! Queries and controls of `GameUi` between ticks.
use super::*;

impl GameUi {
    /// The focused node.
    pub fn focus(&self) -> Option<&UiInteraction> {
        self.focus.as_ref()
    }

    /// Flags of a node after the last tick.
    pub fn state(&self, root: &str, node: &str) -> UiStateFlags {
        self.states
            .get(&UiInteraction {
                root: root.into(),
                node: node.into(),
            })
            .copied()
            .unwrap_or_default()
    }

    /// Every node with at least one flag set after the last tick.
    pub fn states(&self) -> &BTreeMap<UiInteraction, UiStateFlags> {
        &self.states
    }

    /// The hovered node.
    pub fn hovered(&self) -> Option<&UiInteraction> {
        self.hovered.as_ref()
    }

    /// Dropdown whose popup is open.
    pub fn open_popup(&self) -> Option<&UiInteraction> {
        self.popup.as_ref().map(|p| &p.key)
    }

    /// Visible tooltip: owner, text and anchor point.
    pub fn tooltip(&self) -> Option<(&UiInteraction, &str, [f32; 2])> {
        let scale = self.scale();
        self.tooltip
            .as_ref()
            .map(|t| (&t.key, t.text.as_str(), [t.at[0] * scale, t.at[1] * scale]))
    }

    /// Focused text input, when the platform should enable IME/text entry.
    pub fn text_input_focus(&self) -> Option<&UiInteraction> {
        self.editing.as_ref()
    }

    /// Absolute caret rectangle of the focused text input (IME candidate placement).
    pub fn ime_area(&self) -> Option<Rect> {
        let scale = self.scale();
        self.ime_area.map(|r| Rect {
            x: r.x * scale,
            y: r.y * scale,
            width: r.width * scale,
            height: r.height * scale,
        })
    }

    /// UI scale applied to the last tick (1 without accessibility settings).
    pub fn scale(&self) -> f32 {
        if self.ui_scale > 0.0 {
            self.ui_scale
        } else {
            1.0
        }
    }

    pub(in crate::ui_tree) fn set_scale(&mut self, scale: f32) {
        self.ui_scale = scale;
    }

    /// Per-item texts of virtual-list templates per root for the next tick.
    pub(in crate::ui_tree) fn set_item_texts(&mut self, texts: BTreeMap<String, UiItemTexts>) {
        self.item_texts = texts;
    }

    /// The input method's uncommitted text.
    pub fn preedit(&self) -> Option<&UiPreedit> {
        self.preedit.as_ref().map(|(_, p)| p)
    }

    /// Replace the clipboard used by copy, cut and paste.
    pub fn set_clipboard(&mut self, clipboard: Arc<dyn UiClipboard>) {
        self.clipboard = Clipboard(clipboard);
    }

    /// Queue a text-input event for the next tick. Events reach the focused
    /// `TextInput`; they are discarded when none is focused.
    ///
    /// # Errors
    ///
    /// `ui.text_event.invalid` for oversized text or an invalid preedit cursor, or
    /// `ui.text_event.overflow` when 256 events are already queued.
    pub fn push_text_event(&mut self, event: UiTextEvent) -> Result<()> {
        event.validate()?;
        if self.queue.len() >= text_edit::MAX_TEXT_EVENTS {
            return Err(Error::new(
                "ui.text_event.overflow",
                "More than 256 text events queued in one tick",
            ));
        }
        self.queue.push_back(event);
        Ok(())
    }

    /// Reset the interaction state, keeping the clipboard and whether accessibility is on.
    pub fn clear(&mut self) {
        let clipboard = self.clipboard.clone();
        let access = AccessState {
            enabled: self.access.enabled,
            hint: self.access.hint,
            ..Default::default()
        };
        *self = Self {
            clipboard,
            access,
            ..Default::default()
        };
    }

    /// Pause interaction for a modal panel or lost window focus. Focus is
    /// retained; pointer capture, popups, tooltips and IME composition are
    /// cancelled, so a later release cannot activate a widget.
    pub fn suspend(&mut self) {
        self.captured = None;
        self.popup = None;
        self.tooltip = None;
        self.hover_owner = None;
        self.hover_time = 0.0;
        self.hovered = None;
        self.preedit = None;
        self.queue.clear();
    }
}
