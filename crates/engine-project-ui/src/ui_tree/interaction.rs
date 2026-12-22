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
mod api;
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

/// A node of one UI root, as the target of focus, hover or press.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UiInteraction {
    /// Root key.
    pub root: String,
    /// Node ID.
    pub node: String,
}

/// An event a widget raised during a tick.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiWidgetEvent {
    /// Root key.
    pub root: String,
    /// Node ID.
    pub node: String,
    /// Node name.
    pub name: String,
    /// Action name.
    pub action: String,
    /// Value carried by the event.
    pub value: Value,
}

/// Per-tick inputs other than actions.
#[derive(Clone, Copy)]
pub struct UiTickContext<'a> {
    /// Viewport size in pixels.
    pub viewport: [u32; 2],
    /// Seconds since the previous tick (tooltip delays).
    pub dt: f32,
    /// Text shaping and measurement.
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
    /// The open dropdown.
    pub key: UiInteraction,
    /// The highlighted option.
    pub highlight: u32,
    /// The first option visible.
    pub first: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct TooltipState {
    /// The node the tooltip belongs to.
    pub key: UiInteraction,
    /// Tooltip text.
    pub text: String,
    /// Where the tooltip is anchored.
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
    /// Headless tick without fonts or elapsed time (text measures as empty,
    /// tooltips never become visible).
    ///
    /// # Errors
    ///
    /// Any error of [`Self::tick_with`].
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
    ///
    /// # Errors
    ///
    /// The roots cannot be laid out, for example because of a duplicate root ID or an invalid tree.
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
