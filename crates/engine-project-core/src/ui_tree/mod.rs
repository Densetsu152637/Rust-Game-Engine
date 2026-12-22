//! The authored game UI: the `UiRoot` document, its styling, and the pure functions over it
//! (validation, layout, text contract and draw extraction).
//!
//! `UiTree::layout` and `UiRoot::extract_draws` are inherent methods, so layout, chrome, text
//! measuring and draw extraction live beside the types. Interaction, data flow, the shaping
//! text backend and the ECS integration are in `engine_project::ui_tree`.
use crate::{Error, Result, ui::Rect};

#[doc(hidden)]
pub mod accessibility;
#[doc(hidden)]
pub mod animation;
#[doc(hidden)]
pub mod binding;
mod builder;
#[doc(hidden)]
pub mod chrome;
#[doc(hidden)]
pub mod layout;
#[doc(hidden)]
pub mod markup;
#[doc(hidden)]
pub mod render;
#[doc(hidden)]
pub mod root;
/// JSON schema of the UI components.
#[doc(hidden)]
pub mod schema;
#[doc(hidden)]
pub mod selector;
#[doc(hidden)]
pub mod state;
#[doc(hidden)]
pub mod style;
#[doc(hidden)]
pub mod style_schema;
#[doc(hidden)]
pub mod stylesheet;
#[doc(hidden)]
pub mod text;
#[doc(hidden)]
pub mod text_edit;
#[doc(hidden)]
pub mod tree;
#[doc(hidden)]
pub mod widget;
#[doc(hidden)]
pub mod world_panel;

pub use accessibility::{AccessLive, AccessRole, MAX_ACCESS_DESCRIPTION, UiAccessibility};
pub use animation::{
    Easing, InfiniteTag, MAX_ANIMATION_ITERATIONS, MAX_KEYFRAMES, MAX_MOTION_SECONDS,
    MAX_RULE_TRANSITIONS, UiAnimProperty, UiAnimation, UiAnimationDirection, UiAnimationPhase,
    UiIterations, UiKeyframe, UiKeyframes, UiTransition, UiValue,
};
pub use binding::{
    MAX_BIND_ARGS, MAX_BIND_FORMAT, MAX_BIND_PATH, MAX_BIND_SEGMENTS, MAX_DATA_BYTES,
    MAX_DATA_DEPTH, MAX_DATA_ITEMS, MAX_DATA_STRING, MAX_UI_BINDINGS, UiBindMode, UiBindProperty,
    UiBinding, UiData, UiItemTextSource, UiItemTexts, UiPathSegment, parse_path,
};
pub use layout::{MAX_UI_BOXES, UiBox};
pub use markup::{escape_markup, validate_markup};
pub use render::{UI_DIALOG_LAYER, UI_POPUP_LAYER, UiRenderState};
use root::invalid;
pub use root::{MAX_UI_DEPTH, MAX_UI_NODES, UiNode, UiRoot, UiTree};
pub use schema::descriptor;
pub use selector::{MAX_SELECTOR_COMPOUNDS, MAX_SELECTOR_LEN, MAX_SELECTOR_LIST};
pub use state::UiStateFlags;
pub use style::{
    MAX_GRID_TRACKS, MAX_UI_EXTENT, UiAlign, UiEdges, UiGridFlow, UiGridPlacement, UiInset,
    UiJustify, UiLayout, UiLength, UiPosition, UiStyle, UiTrack, UiTrackSize, UiWrap,
};
pub use style_schema::{descriptors, validate_component};
pub use stylesheet::{
    MAX_COMPILED_RULES, MAX_THEME_COST, MAX_THEME_DEPTH, MAX_THEME_KEYFRAMES, MAX_THEME_RULES,
    MAX_THEME_TOKENS, UiComposedTheme, UiRule, UiStyleDelta, UiTheme, UiThemeSet, UiToken,
    UiTokens,
};
pub use text::{
    BitmapTextBackend, NullTextBackend, UiCaretStop, UiGlyphQuad, UiInlineImage, UiLinkRegion,
    UiTextBackend, UiTextGeometry, UiTextKind, UiTextLayout, UiTextMetrics, UiTextRequest,
    strip_markup,
};
pub use text_edit::{
    MAX_TEXT_EVENT_BYTES, MAX_TEXT_EVENTS, MemoryClipboard, UiClipboard, UiEditKey,
    UiEditModifiers, UiPreedit, UiTextEvent,
};
pub use widget::{
    MAX_DIALOG_BUTTONS, MAX_DROPDOWN_OPTIONS, MAX_TABS, MAX_TEMPLATE_NODES, MAX_UI_LABEL,
    MAX_UI_ROOT_TEXT, MAX_UI_TEXT, MAX_VIRTUAL_ITEMS, MAX_VIRTUAL_VISIBLE, UiImageFit,
    UiNavigation, UiScrollAxes, UiTooltip, UiWidget, virtual_range,
};
pub use world_panel::{MAX_PANEL_PIXELS, UiBillboard, UiWorldPanel, UiWorldPointer};

fn intersection(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    Rect {
        x,
        y,
        width: (a.x + a.width).min(b.x + b.width).max(x) - x,
        height: (a.y + a.height).min(b.y + b.height).max(y) - y,
    }
}

/// Whether `point` is inside `rect` (left and top edges included).
#[doc(hidden)]
pub fn contains(rect: Rect, point: [f32; 2]) -> bool {
    point[0] >= rect.x
        && point[1] >= rect.y
        && point[0] < rect.x + rect.width
        && point[1] < rect.y + rect.height
}

/// The rectangle of a whole `viewport`.
#[doc(hidden)]
pub fn viewport_rect(viewport: [u32; 2]) -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        width: viewport[0] as f32,
        height: viewport[1] as f32,
    }
}
