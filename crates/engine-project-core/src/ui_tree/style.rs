//! Authored layout and paint style. Fields map onto taffy flexbox/grid styles in
//! `layout/taffy_style.rs`; every field has a serde default so version-1 JSON
//! keeps loading.
use super::root::invalid;
use crate::Result;
use serde::{Deserialize, Serialize};

/// Upper bound for authored lengths, offsets and spacing in logical pixels.
pub const MAX_UI_EXTENT: f32 = 16384.0;
/// Upper bound for explicit grid tracks per axis and for grid line indices.
pub const MAX_GRID_TRACKS: usize = 64;

/// An authored width, height, minimum, maximum or flex basis.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(tag = "unit", content = "value", rename_all = "snake_case")]
pub enum UiLength {
    /// Logical pixels.
    Pixels(f32),
    /// Fraction of the parent's content box dimension, in 0..=1.
    Percent(f32),
    /// Take the parent's remaining space: flex `1 1 0` with a zero minimum on a
    /// row/column main axis, stretch on a cross axis, stretch in overlay/grid cells.
    #[default]
    Fill,
    /// Content size (measured text, children); CSS `auto`.
    Auto,
}

/// How a node arranges its children.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiLayout {
    /// Overlay: every child is placed at the content-box top-left (plus its
    /// offset/margin); children do not affect each other.
    /// Overlay: every child is placed at the content-box top-left (plus its offset/margin);
    /// children do not affect each other.
    #[default]
    Absolute,
    /// Flex row, left to right.
    Row,
    /// Flex column, top to bottom.
    Column,
    /// Flex row in reverse order.
    RowReverse,
    /// Flex column in reverse order.
    ColumnReverse,
    /// CSS grid using `gridColumns`/`gridRows` tracks.
    Grid,
}

impl UiLayout {
    pub(super) fn is_row(self) -> bool {
        matches!(self, Self::Row | Self::RowReverse)
    }
}

/// Whether a node takes part in its parent's flow.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiPosition {
    /// Placed by the parent's layout.
    #[default]
    Flow,
    /// Out of flow; placed by `inset` against the parent's padding box (CSS absolute).
    Absolute,
}

/// Per-side spacing in logical pixels.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiEdges {
    /// Left side.
    pub left: f32,
    /// Top side.
    pub top: f32,
    /// Right side.
    pub right: f32,
    /// Bottom side.
    pub bottom: f32,
}

impl UiEdges {
    /// The same value on all four sides.
    pub const fn uniform(value: f32) -> Self {
        Self {
            left: value,
            top: value,
            right: value,
            bottom: value,
        }
    }
    fn values(&self) -> [f32; 4] {
        [self.left, self.top, self.right, self.bottom]
    }
}

/// Absolute-position insets; an absent side is `auto`.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiInset {
    /// Distance from the left edge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<f32>,
    /// Distance from the top edge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top: Option<f32>,
    /// Distance from the right edge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<f32>,
    /// Distance from the bottom edge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom: Option<f32>,
}

/// Whether flex items wrap onto more lines.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiWrap {
    /// Keep a single line.
    #[default]
    NoWrap,
    /// Wrap onto further lines.
    Wrap,
    /// Wrap with the lines stacked in reverse order.
    WrapReverse,
}

/// Main-axis distribution (`justify`) and multi-line distribution (`alignContent`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiJustify {
    /// Pack at the start.
    Start,
    /// Pack at the end.
    End,
    /// Pack at the center.
    Center,
    /// Stretch to fill.
    Stretch,
    /// Free space between items only.
    SpaceBetween,
    /// Equal space around each item.
    SpaceAround,
    /// Equal space between items and at both ends.
    SpaceEvenly,
}

/// Cross-axis alignment for `alignItems`/`alignSelf`/`justifyItems`/`justifySelf`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiAlign {
    /// Align to the start.
    Start,
    /// Align to the end.
    End,
    /// Center.
    Center,
    /// Align text baselines.
    Baseline,
    /// Stretch to fill the cross axis.
    Stretch,
}

/// A grid track breadth (also a `minmax` bound).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiTrackSize {
    /// A fixed size.
    Px {
        /// Size in logical pixels.
        value: f32,
    },
    /// A share of the grid container.
    Percent {
        /// Fraction of the grid container, in 0..=1.
        value: f32,
    },
    /// A share of the free space; not allowed as a `minmax` minimum.
    Fr {
        /// Flex factor, above 0 and at most 1024.
        value: f32,
    },
    /// Sized by the grid's `auto` rule.
    Auto,
    /// The smallest size the content allows.
    MinContent,
    /// The size the content takes without wrapping.
    MaxContent,
}

/// One grid track: a breadth or a `minmax` pair.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiTrack {
    /// A fixed size.
    Px {
        /// Size in logical pixels.
        value: f32,
    },
    /// A share of the grid container.
    Percent {
        /// Fraction of the grid container, in 0..=1.
        value: f32,
    },
    /// A share of the free space.
    Fr {
        /// Flex factor, above 0 and at most 1024.
        value: f32,
    },
    /// Sized by the grid's `auto` rule.
    Auto,
    /// The smallest size the content allows.
    MinContent,
    /// The size the content takes without wrapping.
    MaxContent,
    /// A track sized between a minimum and a maximum.
    Minmax {
        /// Lower bound of the track.
        min: UiTrackSize,
        /// Upper bound of the track.
        max: UiTrackSize,
    },
}

/// Direction in which grid items without a placement are filled in.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiGridFlow {
    /// Fill row by row.
    #[default]
    Row,
    /// Fill column by column.
    Column,
    /// Fill row by row, back-filling earlier holes.
    RowDense,
    /// Fill column by column, back-filling earlier holes.
    ColumnDense,
}

/// Grid line placement: 1-based (negative counts from the end) start/end lines
/// and/or a span. `{ "start": 2, "span": 3 }` is CSS `2 / span 3`.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct UiGridPlacement {
    /// Start line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<i16>,
    /// End line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<i16>,
    /// Number of tracks spanned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<u16>,
}

/// Style of one node. Every field defaults (see [`UiStyle::DEFAULT`]) and is
/// omitted from serialized JSON while it equals its default, which keeps
/// snapshots of large trees inside the 64 KiB component limit.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct UiStyle {
    /// Width of the node.
    #[serde(skip_serializing_if = "default_width")]
    pub width: UiLength,
    /// Height of the node.
    #[serde(skip_serializing_if = "default_height")]
    pub height: UiLength,
    /// `auto` means no minimum. `fill` is rejected.
    ///
    /// Minimum width.
    #[serde(skip_serializing_if = "is_auto")]
    pub min_width: UiLength,
    /// Minimum height.
    #[serde(skip_serializing_if = "is_auto")]
    pub min_height: UiLength,
    /// `auto` means no maximum. `fill` is rejected.
    ///
    /// Maximum width.
    #[serde(skip_serializing_if = "is_auto")]
    pub max_width: UiLength,
    /// Maximum height.
    #[serde(skip_serializing_if = "is_auto")]
    pub max_height: UiLength,
    /// Width divided by height, applied when one dimension is content sized.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<f32>,
    /// Translation applied after layout to the node and its subtree; it never
    /// moves siblings (in every layout mode).
    #[serde(skip_serializing_if = "is_zero2")]
    pub offset: [f32; 2],
    /// How the node arranges its children.
    #[serde(skip_serializing_if = "is_default")]
    pub layout: UiLayout,
    /// Whether the node takes part in its parent's flow.
    #[serde(skip_serializing_if = "is_default")]
    pub position: UiPosition,
    /// Insets of an absolutely positioned node.
    #[serde(skip_serializing_if = "is_default")]
    pub inset: UiInset,
    /// Outer spacing per side.
    #[serde(skip_serializing_if = "is_default")]
    pub margin: UiEdges,
    /// Uniform padding; `paddingEdges` overrides it per side when present.
    #[serde(skip_serializing_if = "default_padding")]
    pub padding: f32,
    /// Per-side padding, replacing `padding`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding_edges: Option<UiEdges>,
    /// Gap between rows and columns; `rowGap`/`columnGap` override one axis.
    #[serde(skip_serializing_if = "default_gap")]
    pub gap: f32,
    /// Gap between rows, replacing `gap`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_gap: Option<f32>,
    /// Gap between columns, replacing `gap`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_gap: Option<f32>,
    /// Flex line wrapping.
    #[serde(skip_serializing_if = "is_default")]
    pub wrap: UiWrap,
    /// Main-axis distribution of the children.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub justify: Option<UiJustify>,
    /// Cross-axis alignment of the children.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align_items: Option<UiAlign>,
    /// Cross-axis alignment of this node in its parent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align_self: Option<UiAlign>,
    /// Distribution of multiple lines.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align_content: Option<UiJustify>,
    /// Inline-axis alignment of the children in grid cells.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub justify_items: Option<UiAlign>,
    /// Inline-axis alignment of this node in its grid cell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub justify_self: Option<UiAlign>,
    /// Flex grow; absent means 1 for `fill` main sizes and 0 otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grow: Option<f32>,
    /// Flex shrink; absent means 0 for pixel/percent main sizes (legacy rows
    /// overflow instead of squashing) and 1 for `fill`/`auto`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shrink: Option<f32>,
    /// Flex basis; `auto` uses the main size. `fill` is rejected.
    #[serde(skip_serializing_if = "is_auto")]
    pub basis: UiLength,
    /// Explicit grid column tracks.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub grid_columns: Vec<UiTrack>,
    /// Explicit grid row tracks.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub grid_rows: Vec<UiTrack>,
    /// Size of implicit columns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grid_auto_columns: Option<UiTrack>,
    /// Size of implicit rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grid_auto_rows: Option<UiTrack>,
    /// Fill direction of automatically placed grid items.
    #[serde(skip_serializing_if = "is_default")]
    pub grid_auto_flow: UiGridFlow,
    /// Column placement of this node in its parent grid.
    #[serde(skip_serializing_if = "is_default")]
    pub grid_column: UiGridPlacement,
    /// Row placement of this node in its parent grid.
    #[serde(skip_serializing_if = "is_default")]
    pub grid_row: UiGridPlacement,
    /// Whether the node clips its children to its own bounds.
    #[serde(skip_serializing_if = "default_clip")]
    pub clip: bool,
    /// Background color, RGBA in 0..=1.
    #[serde(skip_serializing_if = "default_background")]
    pub background: [f32; 4],
    /// Foreground color, RGBA in 0..=1.
    #[serde(skip_serializing_if = "default_foreground")]
    pub foreground: [f32; 4],
    /// Accent color, RGBA in 0..=1.
    #[serde(skip_serializing_if = "default_accent")]
    pub accent: [f32; 4],
    /// Font name; empty for the default.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub font: String,
    /// Text size multiplier (0.01 to 16).
    #[serde(skip_serializing_if = "default_font_scale")]
    pub font_scale: f32,
    /// Paint opacity in 0..=1, multiplied into the node's and its descendants'
    /// draws. It never affects layout or hit testing.
    #[serde(skip_serializing_if = "default_opacity")]
    pub opacity: f32,
    /// Paint scale about the border-box centre, applied to the node's and its
    /// descendants' draws. It never affects layout or hit testing.
    #[serde(skip_serializing_if = "default_scale")]
    pub scale: f32,
}

impl UiStyle {
    /// The style of a node that authors nothing.
    pub const DEFAULT: Self = Self {
        width: UiLength::Pixels(120.0),
        height: UiLength::Pixels(28.0),
        min_width: UiLength::Auto,
        min_height: UiLength::Auto,
        max_width: UiLength::Auto,
        max_height: UiLength::Auto,
        aspect_ratio: None,
        offset: [0.0; 2],
        layout: UiLayout::Absolute,
        position: UiPosition::Flow,
        inset: UiInset {
            left: None,
            top: None,
            right: None,
            bottom: None,
        },
        margin: UiEdges::uniform(0.0),
        padding: 4.0,
        padding_edges: None,
        gap: 4.0,
        row_gap: None,
        column_gap: None,
        wrap: UiWrap::NoWrap,
        justify: None,
        align_items: None,
        align_self: None,
        align_content: None,
        justify_items: None,
        justify_self: None,
        grow: None,
        shrink: None,
        basis: UiLength::Auto,
        grid_columns: Vec::new(),
        grid_rows: Vec::new(),
        grid_auto_columns: None,
        grid_auto_rows: None,
        grid_auto_flow: UiGridFlow::Row,
        grid_column: UiGridPlacement {
            start: None,
            end: None,
            span: None,
        },
        grid_row: UiGridPlacement {
            start: None,
            end: None,
            span: None,
        },
        clip: true,
        background: [0.1, 0.12, 0.16, 1.0],
        foreground: [1.0; 4],
        accent: [0.25, 0.6, 1.0, 1.0],
        font: String::new(),
        font_scale: 1.0,
        opacity: 1.0,
        scale: 1.0,
    };

    /// Resolved per-side padding.
    pub fn padding_edges(&self) -> UiEdges {
        self.padding_edges.unwrap_or(UiEdges::uniform(self.padding))
    }
}

impl Default for UiStyle {
    fn default() -> Self {
        Self::DEFAULT
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}
fn is_auto(value: &UiLength) -> bool {
    *value == UiLength::Auto
}
fn is_zero2(value: &[f32; 2]) -> bool {
    *value == [0.0; 2]
}
macro_rules! default_check {
    ($($name:ident: $field:ident: $ty:ty),* $(,)?) => {
        $(fn $name(value: &$ty) -> bool { *value == UiStyle::DEFAULT.$field })*
    };
}
default_check!(
    default_width: width: UiLength,
    default_height: height: UiLength,
    default_padding: padding: f32,
    default_gap: gap: f32,
    default_clip: clip: bool,
    default_background: background: [f32; 4],
    default_foreground: foreground: [f32; 4],
    default_accent: accent: [f32; 4],
    default_font_scale: font_scale: f32,
    default_opacity: opacity: f32,
    default_scale: scale: f32,
);

fn extent(value: f32) -> bool {
    value.is_finite() && (0.0..=MAX_UI_EXTENT).contains(&value)
}
fn signed_extent(value: f32) -> bool {
    value.is_finite() && value.abs() <= MAX_UI_EXTENT
}
fn valid_length(length: UiLength, allow_fill: bool) -> bool {
    match length {
        UiLength::Fill => allow_fill,
        UiLength::Auto => true,
        UiLength::Pixels(n) => extent(n),
        UiLength::Percent(n) => n.is_finite() && (0.0..=1.0).contains(&n),
    }
}
fn valid_breadth(size: UiTrackSize, as_min: bool) -> bool {
    match size {
        UiTrackSize::Px { value } => extent(value),
        UiTrackSize::Percent { value } => value.is_finite() && (0.0..=1.0).contains(&value),
        // CSS forbids flexible minimums.
        UiTrackSize::Fr { value } => !as_min && value.is_finite() && value > 0.0 && value <= 1024.0,
        UiTrackSize::Auto | UiTrackSize::MinContent | UiTrackSize::MaxContent => true,
    }
}
fn valid_track(track: UiTrack) -> bool {
    match track {
        UiTrack::Minmax { min, max } => valid_breadth(min, true) && valid_breadth(max, false),
        UiTrack::Px { value } => valid_breadth(UiTrackSize::Px { value }, false),
        UiTrack::Percent { value } => valid_breadth(UiTrackSize::Percent { value }, false),
        UiTrack::Fr { value } => valid_breadth(UiTrackSize::Fr { value }, false),
        UiTrack::Auto | UiTrack::MinContent | UiTrack::MaxContent => true,
    }
}
fn valid_placement(p: UiGridPlacement) -> bool {
    let line = |v: Option<i16>| {
        v.is_none_or(|v| v != 0 && v.unsigned_abs() as usize <= MAX_GRID_TRACKS + 1)
    };
    line(p.start)
        && line(p.end)
        && p.span
            .is_none_or(|s| s >= 1 && s as usize <= MAX_GRID_TRACKS)
        && !(p.start.is_some() && p.end.is_some() && p.span.is_some())
}

impl UiStyle {
    /// Check ranges; `id` names the node in the error message.
    pub(super) fn validate(&self, id: &str) -> Result<()> {
        let s = self;
        let colors = [s.background, s.foreground, s.accent];
        let ok = valid_length(s.width, true)
            && valid_length(s.height, true)
            && [
                s.min_width,
                s.min_height,
                s.max_width,
                s.max_height,
                s.basis,
            ]
            .into_iter()
            .all(|l| valid_length(l, false))
            && s.aspect_ratio
                .is_none_or(|r| r.is_finite() && (0.001..=1000.0).contains(&r))
            && s.offset.into_iter().all(signed_extent)
            && [s.inset.left, s.inset.top, s.inset.right, s.inset.bottom]
                .into_iter()
                .flatten()
                .all(signed_extent)
            && s.margin.values().into_iter().all(signed_extent)
            && extent(s.padding)
            && s.padding_edges
                .is_none_or(|p| p.values().into_iter().all(extent))
            && extent(s.gap)
            && [s.row_gap, s.column_gap].into_iter().flatten().all(extent)
            && [s.grow, s.shrink]
                .into_iter()
                .flatten()
                .all(|v| v.is_finite() && (0.0..=1024.0).contains(&v))
            && s.grid_columns.len() <= MAX_GRID_TRACKS
            && s.grid_rows.len() <= MAX_GRID_TRACKS
            && s.grid_columns
                .iter()
                .chain(&s.grid_rows)
                .chain(s.grid_auto_columns.iter())
                .chain(s.grid_auto_rows.iter())
                .all(|t| valid_track(*t))
            && valid_placement(s.grid_column)
            && valid_placement(s.grid_row)
            && s.font_scale.is_finite()
            && (0.01..=16.0).contains(&s.font_scale)
            && s.font.len() <= 128
            && s.opacity.is_finite()
            && (0.0..=1.0).contains(&s.opacity)
            && s.scale.is_finite()
            && (0.0..=16.0).contains(&s.scale)
            && colors
                .iter()
                .flatten()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v));
        if ok {
            Ok(())
        } else {
            Err(invalid(format!(
                "Invalid style metrics, track, placement or color on UI node {id}"
            )))
        }
    }
}
