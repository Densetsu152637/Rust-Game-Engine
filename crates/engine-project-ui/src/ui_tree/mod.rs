//! Retained, authored game UI in logical pixels. Independent of the editor UI.
//!
//! The authored document, styling, layout, text contract and draw extraction are in
//! `engine_project_core::ui_tree` and are re-exported here by name: `style`
//! (layout/paint style), `widget` (widget kinds), `tree` (hierarchy + validation),
//! `layout` (taffy flexbox/grid), `text` (text backend contract), `text_edit`
//! (text-input event model), `render` (draw extraction), `root` (the `UiRoot`
//! component), `schema` (authoring descriptor), `builder` (native constructors),
//! `markup` (rich-text parsing), `state` (interaction flags), `selector`,
//! `stylesheet` (themes and cascade), `animation` (transitions, keyframes) and
//! `style_schema` (the styling descriptors).
//!
//! Module map of this directory: `navigation` (tab order + spatial focus),
//! `interaction` (`GameUi` resource), `selecting_text` and `shaped_text` (text
//! backends), `accessibility` (access tree and actions) and `world` (ECS
//! integration). The styling layer (`docs/ui-styling.md`) adds `resolve` (the one
//! style-resolution step), `binding` (data binding) and `world_panel` (world-space
//! panels). The authoring layer (`docs/ui-authoring.md`) adds `document` (edit
//! operations, undo, selection), `diff`, `inspect` (layout inspection), `raster`
//! (CPU rasterizer) and `preview` (headless rendering). `gpu` is the hand-off to the
//! UI render features of `engine-ui-render` (`docs/ui-render.md`). `localize` applies
//! message references and per-locale asset overrides (`docs/localization.md`).
use crate::{Error, Result, ui::Rect};
use engine_project_core::ui_tree::{
    animation, chrome, layout, markup, stylesheet, text, text_edit,
};
use serde::{Deserialize, Serialize};

mod accessibility;
mod binding;
mod diff;
mod document;
mod gpu;
mod inspect;
mod interaction;
mod localize;
mod navigation;
mod preview;
mod raster;
mod resolve;
mod selecting_text;
mod shaped_text;
mod world;
mod world_panel;

pub use accessibility::{
    AccessAction, AccessId, AccessLive, AccessNode, AccessPart, AccessRole, AccessScroll,
    AccessStates, AccessTree, AccessUpdate, AccessValue, MAX_ACCESS_DESCRIPTION, MAX_ACCESS_NAME,
    MAX_ACCESS_OUTCOMES, MAX_ACCESS_REQUESTS, UiAccessAction, UiAccessOutcome, UiAccessRequest,
    UiAccessStatus, UiAccessibility,
};
pub use binding::{
    MAX_BIND_ARGS, MAX_BIND_FORMAT, MAX_BIND_PATH, MAX_BIND_SEGMENTS, MAX_DATA_BYTES,
    MAX_DATA_DEPTH, MAX_DATA_ITEMS, MAX_DATA_STRING, MAX_UI_BINDINGS, UiBindMode, UiBindProperty,
    UiBinding, UiBindingState, UiBindingStats, UiData, UiDataContext, UiItemTextSource,
    UiItemTexts, UiPathSegment, UiStringResolver, parse_path,
};
pub use diff::{UiDiff, UiNodeChange, diff_ops, diff_roots};
pub use document::{
    DEFAULT_UI_HISTORY, MAX_UI_HISTORY, MAX_UI_OPS, MAX_UI_PATCH_BYTES, UI_WIDGET_KINDS, UiChange,
    UiChangeKind, UiDocument, UiOp, UiOpReport, apply_ops,
};
pub use engine_project_core::ui_tree::{
    BitmapTextBackend, Easing, InfiniteTag, MAX_ANIMATION_ITERATIONS, MAX_COMPILED_RULES,
    MAX_DIALOG_BUTTONS, MAX_DROPDOWN_OPTIONS, MAX_GRID_TRACKS, MAX_KEYFRAMES, MAX_MOTION_SECONDS,
    MAX_RULE_TRANSITIONS, MAX_SELECTOR_COMPOUNDS, MAX_SELECTOR_LEN, MAX_SELECTOR_LIST, MAX_TABS,
    MAX_TEMPLATE_NODES, MAX_TEXT_EVENT_BYTES, MAX_TEXT_EVENTS, MAX_THEME_COST, MAX_THEME_DEPTH,
    MAX_THEME_KEYFRAMES, MAX_THEME_RULES, MAX_THEME_TOKENS, MAX_UI_BOXES, MAX_UI_DEPTH,
    MAX_UI_EXTENT, MAX_UI_LABEL, MAX_UI_NODES, MAX_UI_ROOT_TEXT, MAX_UI_TEXT, MAX_VIRTUAL_ITEMS,
    MAX_VIRTUAL_VISIBLE, MemoryClipboard, NullTextBackend, UI_DIALOG_LAYER, UI_POPUP_LAYER,
    UiAlign, UiAnimProperty, UiAnimation, UiAnimationDirection, UiAnimationPhase, UiBox,
    UiCaretStop, UiClipboard, UiComposedTheme, UiEdges, UiEditKey, UiEditModifiers, UiGlyphQuad,
    UiGridFlow, UiGridPlacement, UiImageFit, UiInlineImage, UiInset, UiIterations, UiJustify,
    UiKeyframe, UiKeyframes, UiLayout, UiLength, UiLinkRegion, UiNavigation, UiNode, UiPosition,
    UiPreedit, UiRenderState, UiRoot, UiRule, UiScrollAxes, UiStateFlags, UiStyle, UiStyleDelta,
    UiTextBackend, UiTextEvent, UiTextGeometry, UiTextKind, UiTextLayout, UiTextMetrics,
    UiTextRequest, UiTheme, UiThemeSet, UiToken, UiTokens, UiTooltip, UiTrack, UiTrackSize,
    UiTransition, UiTree, UiValue, UiWidget, UiWrap, descriptor, descriptors, escape_markup,
    strip_markup, validate_component, validate_markup, virtual_range,
};
use engine_project_core::ui_tree::{contains, root::invalid, viewport_rect};
pub use gpu::{
    FEATURE_COLOR_FILTER, FEATURE_SDF_TEXT, FEATURE_WORLD, UiFeatureReport, UiFeatureState,
    UiFeatureStatus, UiGpuFeature, UiGpuFrame, UiGpuQueue, UiGpuRouting, UiRenderStatus,
    WorldBillboard, WorldUiDraw, WorldUiItem, WorldUiKind, is_sdf_draw,
};
pub use inspect::{
    MAX_UI_ISSUES, UiHitMode, UiInspection, UiIssue, UiIssueSeverity, UiNodeLayout, inspect_layout,
    state_flag, state_names,
};
pub use interaction::{GameUi, UiInteraction, UiTickContext, UiWidgetEvent};
pub use localize::localize_root;
pub use navigation::UiDirection;
pub use preview::{
    UiPreview, UiPreviewAssets, UiPreviewOptions, UiViewOptions, effective_root,
    referenced_textures, render_preview,
};
pub use raster::{
    MAX_RASTER_DIMENSION, MAX_RASTER_DRAWS, MAX_RASTER_FILL, MAX_RASTER_TRIANGLES, RasterImage,
    RasterOptions, UiSampling, painted_bounds, rasterize,
};
pub use resolve::{UiStyleRuntime, UiStyleSettings};
pub use selecting_text::SelectingTextBackend;
pub(crate) use shaped_text::PlacedText;
pub use shaped_text::{
    EngineTextBackend, SdfPathStatus, TextRenderState, TextRenderStatus, UiTextStats,
};
pub use world::{
    UiExtraction, UiTickEvents, extract_world, extract_world_routed, extract_world_with, register,
    reset_world, tick_world,
};
pub use world_panel::{
    MAX_PANEL_PIXELS, PANEL_Z_STEP, UiBillboard, UiWorldPanel, UiWorldPanels, UiWorldPointer,
    camera2d_ray, camera3d_ray, clip_quads, world_mesh,
};

/// Retained roots per world.
pub const MAX_UI_ROOTS: usize = 64;
