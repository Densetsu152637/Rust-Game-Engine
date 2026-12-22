//! `GameUi`: focus, pointer capture, hover/tooltips, popups, modal stacking,
//! keyboard/gamepad navigation and text editing over retained roots.
use super::{
    accessibility::{AccessInput, AccessState},
    chrome::{self, Popup},
    layout::Laid,
    navigation::{self, UiDirection},
    text_edit::{Edit, MemoryClipboard, UiClipboard, UiEditKey, UiPreedit, UiTextEvent},
    *,
};
use crate::input::ActionFrame;
use bevy_ecs::prelude::Resource;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

mod access;
mod frame;
mod keyboard;
mod pointer;
mod popup;
mod refresh;
mod text_input;
mod widget_ops;

use frame::{Frame, Target, node, node_mut};
use popup::popup_geometry;
use widget_ops::{
    activate, close_dialog, event, link_event, link_regions, quantize, scroll_to, select,
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UiInteraction {
    pub root: String,
    pub node: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiWidgetEvent {
    pub root: String,
    pub node: String,
    pub name: String,
    pub action: String,
    pub value: Value,
}

/// Per-tick inputs other than actions.
#[derive(Clone, Copy)]
pub struct UiTickContext<'a> {
    pub viewport: [u32; 2],
    /// Seconds since the previous tick (tooltip delays).
    pub dt: f32,
    pub text: &'a dyn UiTextBackend,
}

#[derive(Clone, Debug, PartialEq)]
enum Capture {
    /// Pointer press on a widget, held.
    Press(UiInteraction),
    Slider(UiInteraction),
    /// Content drag on a scroll view.
    Drag {
        key: UiInteraction,
        pointer: [f32; 2],
        offset: [f32; 2],
    },
    /// Scrollbar thumb drag on one axis.
    Thumb {
        key: UiInteraction,
        axis: usize,
        pointer: [f32; 2],
        offset: [f32; 2],
    },
    /// Text selection drag.
    Select(UiInteraction),
}

impl Capture {
    fn key(&self) -> &UiInteraction {
        match self {
            Self::Press(k) | Self::Slider(k) | Self::Select(k) => k,
            Self::Drag { key, .. } | Self::Thumb { key, .. } => key,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PopupState {
    pub key: UiInteraction,
    pub highlight: u32,
    pub first: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct TooltipState {
    pub key: UiInteraction,
    pub text: String,
    pub at: [f32; 2],
}

#[derive(Clone)]
struct Clipboard(Arc<dyn UiClipboard>);

impl std::fmt::Debug for Clipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UiClipboard")
    }
}

impl Default for Clipboard {
    fn default() -> Self {
        Self(Arc::new(MemoryClipboard::default()))
    }
}

/// Retains interaction state; widget values live in `UiRoot`.
#[derive(Clone, Debug, Default, Resource)]
pub struct GameUi {
    pub(crate) focus: Option<UiInteraction>,
    captured: Option<Capture>,
    hovered: Option<UiInteraction>,
    hover_owner: Option<UiInteraction>,
    hover_time: f32,
    pub(super) tooltip: Option<TooltipState>,
    pub(super) popup: Option<PopupState>,
    /// Highlighted button of the active modal dialog.
    pub(super) dialog_choice: Option<(UiInteraction, u32)>,
    queue: VecDeque<UiTextEvent>,
    pub(super) preedit: Option<(UiInteraction, UiPreedit)>,
    editing: Option<UiInteraction>,
    ime_area: Option<Rect>,
    clipboard: Clipboard,
    states: BTreeMap<UiInteraction, UiStateFlags>,
    /// Keyboard navigation moved focus this tick: scroll it into view.
    reveal_focus: bool,
    /// UI scale of the last tick (layout units to window pixels); 0 means 1.
    ui_scale: f32,
    /// Accessibility tree, assistive-technology requests and their outcomes.
    access: AccessState,
    /// Per-item texts of virtual-list templates per root, set before each
    /// tick so the accessibility tree names the rows as they are drawn.
    item_texts: BTreeMap<String, UiItemTexts>,
}

impl GameUi {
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

    pub(super) fn set_scale(&mut self, scale: f32) {
        self.ui_scale = scale;
    }

    /// Per-item texts of virtual-list templates per root for the next tick.
    pub(super) fn set_item_texts(&mut self, texts: BTreeMap<String, UiItemTexts>) {
        self.item_texts = texts;
    }

    pub fn preedit(&self) -> Option<&UiPreedit> {
        self.preedit.as_ref().map(|(_, p)| p)
    }

    /// Replace the clipboard used by copy, cut and paste.
    pub fn set_clipboard(&mut self, clipboard: Arc<dyn UiClipboard>) {
        self.clipboard = Clipboard(clipboard);
    }

    /// Queue a text-input event for the next tick. Events reach the focused
    /// `TextInput`; they are discarded when none is focused.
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

    /// Headless tick without fonts or elapsed time (text measures as empty,
    /// tooltips never become visible).
    pub fn tick(
        &mut self,
        roots: &mut [(String, UiRoot)],
        viewport: [u32; 2],
        input: &ActionFrame,
    ) -> Result<Vec<UiWidgetEvent>> {
        self.tick_with(
            roots,
            input,
            &UiTickContext {
                viewport,
                dt: 0.0,
                text: &NullTextBackend,
            },
        )
    }

    /// Root IDs must be unique. Roots are painted/hit-tested by (layer, root ID);
    /// open dialogs paint and hit-test above all roots, dropdown popups above
    /// those. Actions: ui_click (pointer press/hold), ui_confirm, ui_cancel,
    /// ui_next/ui_previous (tab order), ui_up/ui_down/ui_left/ui_right
    /// (spatial navigation unless the focused widget consumes the direction).
    pub fn tick_with(
        &mut self,
        roots: &mut [(String, UiRoot)],
        input: &ActionFrame,
        ctx: &UiTickContext<'_>,
    ) -> Result<Vec<UiWidgetEvent>> {
        let frame = Frame::build(roots, ctx)?;
        self.retain(&frame, roots);
        let mut events = vec![];
        self.apply_access(roots, &frame, &mut events);
        if !input.focused {
            self.suspend();
        } else {
            self.step(roots, &frame, input, ctx, &mut events);
        }
        self.queue.clear();
        if std::mem::take(&mut self.reveal_focus)
            && let Some(focus) = self.focus.clone()
        {
            self.scroll_into_view(roots, &frame, &focus.root, &focus.node, None, &mut events);
        }
        self.refresh(roots, &frame, input, ctx);
        self.build_access(roots, &frame);
        Ok(events)
    }

    /// Drop state referring to targets that no longer exist.
    fn retain(&mut self, frame: &Frame, roots: &[(String, UiRoot)]) {
        let live = |key: &UiInteraction| frame.find(key).is_some();
        if self.focus.as_ref().is_some_and(|k| !live(k)) {
            self.focus = None;
        }
        if self.captured.as_ref().is_some_and(|c| !live(c.key())) {
            self.captured = None;
        }
        if self.popup.as_ref().is_some_and(|p| {
            frame.find(&p.key).is_none_or(|t| {
                !matches!(
                    node(roots, &frame.targets[t]).widget,
                    UiWidget::Dropdown { .. }
                )
            })
        }) {
            self.popup = None;
        }
        if self
            .preedit
            .as_ref()
            .is_some_and(|(k, _)| Some(k) != self.focus.as_ref())
        {
            self.preedit = None;
        }
    }

    fn step(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        input: &ActionFrame,
        ctx: &UiTickContext<'_>,
        events: &mut Vec<UiWidgetEvent>,
    ) {
        let pointer = input.pointer;
        let pointer_ok = pointer.iter().all(|v| v.is_finite());
        // Focus trap: an open modal owns focus.
        if let Some(m) = frame.modal {
            let key = &frame.targets[m].key;
            if self
                .focus
                .as_ref()
                .is_none_or(|f| frame.find(f).is_none_or(|t| !frame.allowed(t)))
            {
                self.focus = Some(key.clone());
            }
            if self.dialog_choice.as_ref().is_none_or(|(k, _)| k != key) {
                self.dialog_choice = Some((key.clone(), 0));
            }
            if self
                .popup
                .as_ref()
                .is_some_and(|p| frame.find(&p.key).is_none_or(|t| !frame.allowed(t)))
            {
                self.popup = None;
            }
        } else {
            self.dialog_choice = None;
        }
        self.hover(roots, frame, pointer, pointer_ok, input, ctx.dt);
        if self.popup.is_some() {
            self.popup_input(roots, frame, input, events);
            return;
        }
        let navigated = self.navigate(roots, frame, input);
        if input.pressed("ui_click") && pointer_ok {
            self.press(roots, frame, pointer, ctx, events);
        } else if input.held("ui_click") && pointer_ok {
            self.drag(roots, frame, pointer, ctx, events);
        } else if !input.held("ui_click") {
            self.captured = None;
        }
        if input.wheel != [0.0; 2] && pointer_ok && input.wheel.iter().all(|v| v.is_finite()) {
            self.wheel(roots, frame, pointer, input.wheel, events);
        }
        // At most one activation per widget per tick when keyboard and pointer coincide.
        if !input.pressed("ui_click") && !input.held("ui_click") {
            self.keyboard(roots, frame, input, navigated, ctx, events);
        }
        self.edit_text(roots, frame, ctx, events);
    }
}
