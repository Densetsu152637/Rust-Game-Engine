//! Conversion of a node's authored style into the taffy style.
use super::{Parent, SCROLLBAR};
use crate::ui_tree::{
    UiAlign, UiEdges, UiGridFlow, UiGridPlacement, UiJustify, UiLayout, UiLength, UiNode,
    UiPosition, UiStyle, UiTrack, UiTrackSize, UiWidget, UiWrap,
};
use taffy as tf;

pub(super) fn overlay_container() -> tf::Style {
    let cell = tf::GridTemplateComponent::Single(tf::MinMax {
        min: tf::MinTrackSizingFunction::length(0.0),
        max: tf::MaxTrackSizingFunction::fr(1.0),
    });
    tf::Style {
        display: tf::Display::Grid,
        grid_template_columns: vec![cell.clone()],
        grid_template_rows: vec![cell],
        justify_items: tf::AlignItems::START,
        align_items: tf::AlignItems::START,
        ..Default::default()
    }
}

fn dimension(length: UiLength) -> tf::Dimension {
    match length {
        UiLength::Pixels(n) => tf::Dimension::length(n),
        UiLength::Percent(n) => tf::Dimension::percent(n),
        UiLength::Fill | UiLength::Auto => tf::Dimension::auto(),
    }
}

fn bound(length: UiLength) -> tf::LengthPercentageAuto {
    match length {
        UiLength::Pixels(n) => tf::LengthPercentageAuto::length(n),
        UiLength::Percent(n) => tf::LengthPercentageAuto::percent(n),
        UiLength::Fill | UiLength::Auto => tf::LengthPercentageAuto::auto(),
    }
}

fn align(value: UiAlign) -> tf::AlignItems {
    match value {
        UiAlign::Start => tf::AlignItems::START,
        UiAlign::End => tf::AlignItems::END,
        UiAlign::Center => tf::AlignItems::CENTER,
        UiAlign::Baseline => tf::AlignItems::BASELINE,
        UiAlign::Stretch => tf::AlignItems::STRETCH,
    }
}

fn distribute(value: UiJustify) -> tf::AlignContent {
    match value {
        UiJustify::Start => tf::AlignContent::START,
        UiJustify::End => tf::AlignContent::END,
        UiJustify::Center => tf::AlignContent::CENTER,
        UiJustify::Stretch => tf::AlignContent::STRETCH,
        UiJustify::SpaceBetween => tf::AlignContent::SPACE_BETWEEN,
        UiJustify::SpaceAround => tf::AlignContent::SPACE_AROUND,
        UiJustify::SpaceEvenly => tf::AlignContent::SPACE_EVENLY,
    }
}

fn breadth(size: UiTrackSize) -> (tf::MinTrackSizingFunction, tf::MaxTrackSizingFunction) {
    use tf::{MaxTrackSizingFunction as Max, MinTrackSizingFunction as Min};
    match size {
        UiTrackSize::Px { value } => (Min::length(value), Max::length(value)),
        UiTrackSize::Percent { value } => (Min::percent(value), Max::percent(value)),
        // A bare `fr` track is `minmax(auto, Nfr)` in CSS.
        UiTrackSize::Fr { value } => (Min::auto(), Max::fr(value)),
        UiTrackSize::Auto => (Min::auto(), Max::auto()),
        UiTrackSize::MinContent => (Min::min_content(), Max::min_content()),
        UiTrackSize::MaxContent => (Min::max_content(), Max::max_content()),
    }
}

fn track(track: UiTrack) -> tf::TrackSizingFunction {
    let (min, max) = match track {
        UiTrack::Px { value } => breadth(UiTrackSize::Px { value }),
        UiTrack::Percent { value } => breadth(UiTrackSize::Percent { value }),
        UiTrack::Fr { value } => breadth(UiTrackSize::Fr { value }),
        UiTrack::Auto => breadth(UiTrackSize::Auto),
        UiTrack::MinContent => breadth(UiTrackSize::MinContent),
        UiTrack::MaxContent => breadth(UiTrackSize::MaxContent),
        UiTrack::Minmax { min, max } => (breadth(min).0, breadth(max).1),
    };
    tf::MinMax { min, max }
}

fn placement(p: UiGridPlacement) -> tf::Line<tf::GridPlacement> {
    let line = |v: i16| tf::GridPlacement::Line(v.into());
    let start = p.start.map(line);
    let end = p.end.map(line);
    let span = p.span.map(tf::GridPlacement::Span);
    match (start, end, span) {
        (None, Some(end), Some(span)) => tf::Line { start: span, end },
        (start, end, span) => tf::Line {
            start: start.unwrap_or(tf::GridPlacement::Auto),
            end: end.or(span).unwrap_or(tf::GridPlacement::Auto),
        },
    }
}

/// Resolved padding including widget chrome, clamped to half of a pixel size
/// on each side as legacy layout did.
fn padding(node: &UiNode) -> UiEdges {
    let s = &node.style;
    let mut p = s.padding_edges();
    match &node.widget {
        UiWidget::Tabs { header_height, .. } => p.top += header_height,
        UiWidget::ModalDialog {
            title_height,
            button_height,
            buttons,
            ..
        } => {
            p.top += title_height;
            if !buttons.is_empty() {
                p.bottom += button_height;
            }
        }
        UiWidget::ScrollView {
            axes,
            scrollbars: true,
            ..
        } => {
            if axes.vertical() {
                p.right += SCROLLBAR;
            }
            if axes.horizontal() {
                p.bottom += SCROLLBAR;
            }
        }
        _ => {}
    }
    if let UiLength::Pixels(w) = s.width {
        p.left = p.left.min(w / 2.0);
        p.right = p.right.min(w / 2.0);
    }
    if let UiLength::Pixels(h) = s.height {
        p.top = p.top.min(h / 2.0);
        p.bottom = p.bottom.min(h / 2.0);
    }
    p
}

pub(super) fn taffy_style(node: &UiNode, parent: Parent) -> tf::Style {
    let s = &node.style;
    let mut t = display_style(node);
    container_properties(&mut t, node);
    item_properties(&mut t, s);
    if s.position == UiPosition::Absolute {
        absolute_item(&mut t, s);
    } else {
        flow_item(&mut t, s, parent);
    }
    t
}

/// The display mode and tracks or direction chosen by the widget and layout.
fn display_style(node: &UiNode) -> tf::Style {
    let s = &node.style;
    match (&node.widget, s.layout) {
        (UiWidget::VirtualList { horizontal, .. }, _) => tf::Style {
            display: tf::Display::Flex,
            flex_direction: if *horizontal {
                tf::FlexDirection::Row
            } else {
                tf::FlexDirection::Column
            },
            ..Default::default()
        },
        (_, UiLayout::Absolute) => overlay_container(),
        (_, UiLayout::Grid) => tf::Style {
            display: tf::Display::Grid,
            grid_template_columns: s
                .grid_columns
                .iter()
                .map(|t| tf::GridTemplateComponent::Single(track(*t)))
                .collect(),
            grid_template_rows: s
                .grid_rows
                .iter()
                .map(|t| tf::GridTemplateComponent::Single(track(*t)))
                .collect(),
            grid_auto_columns: s.grid_auto_columns.map(track).into_iter().collect(),
            grid_auto_rows: s.grid_auto_rows.map(track).into_iter().collect(),
            grid_auto_flow: match s.grid_auto_flow {
                UiGridFlow::Row => tf::GridAutoFlow::Row,
                UiGridFlow::Column => tf::GridAutoFlow::Column,
                UiGridFlow::RowDense => tf::GridAutoFlow::RowDense,
                UiGridFlow::ColumnDense => tf::GridAutoFlow::ColumnDense,
            },
            ..Default::default()
        },
        (_, layout) => tf::Style {
            display: tf::Display::Flex,
            flex_direction: match layout {
                UiLayout::Row => tf::FlexDirection::Row,
                UiLayout::RowReverse => tf::FlexDirection::RowReverse,
                UiLayout::ColumnReverse => tf::FlexDirection::ColumnReverse,
                _ => tf::FlexDirection::Column,
            },
            ..Default::default()
        },
    }
}

/// Alignment, wrapping, gaps, padding and overflow applied to the children.
fn container_properties(t: &mut tf::Style, node: &UiNode) {
    let s = &node.style;
    if let Some(a) = s.align_items {
        t.align_items = align(a);
    }
    if let Some(a) = s.justify_items {
        t.justify_items = align(a);
    }
    if let Some(j) = s.justify {
        t.justify_content = distribute(j);
    }
    if let Some(j) = s.align_content {
        t.align_content = distribute(j);
    }
    t.flex_wrap = match s.wrap {
        UiWrap::NoWrap => tf::FlexWrap::NoWrap,
        UiWrap::Wrap => tf::FlexWrap::Wrap,
        UiWrap::WrapReverse => tf::FlexWrap::WrapReverse,
    };
    t.gap = tf::Size {
        width: tf::LengthPercentage::length(s.column_gap.unwrap_or(s.gap)),
        height: tf::LengthPercentage::length(s.row_gap.unwrap_or(s.gap)),
    };
    let p = padding(node);
    t.padding = tf::Rect {
        left: tf::LengthPercentage::length(p.left),
        right: tf::LengthPercentage::length(p.right),
        top: tf::LengthPercentage::length(p.top),
        bottom: tf::LengthPercentage::length(p.bottom),
    };
    if let UiWidget::ScrollView { axes, .. } = &node.widget {
        let scroll = |on: bool| {
            if on {
                tf::Overflow::Scroll
            } else {
                tf::Overflow::Visible
            }
        };
        t.overflow = tf::Point {
            x: scroll(axes.horizontal()),
            y: scroll(axes.vertical()),
        };
    }
}

/// Margin, sizes, self alignment and position kind, whatever the parent.
fn item_properties(t: &mut tf::Style, s: &UiStyle) {
    let m = s.margin;
    t.margin = tf::Rect {
        left: tf::LengthPercentageAuto::length(m.left),
        right: tf::LengthPercentageAuto::length(m.right),
        top: tf::LengthPercentageAuto::length(m.top),
        bottom: tf::LengthPercentageAuto::length(m.bottom),
    };
    t.size = tf::Size {
        width: dimension(s.width),
        height: dimension(s.height),
    };
    t.min_size = tf::Size {
        width: bound(s.min_width),
        height: bound(s.min_height),
    };
    t.max_size = tf::Size {
        width: bound(s.max_width),
        height: bound(s.max_height),
    };
    t.aspect_ratio = s.aspect_ratio;
    t.align_self = s.align_self.map(align);
    t.justify_self = s.justify_self.map(align);
    t.flex_basis = dimension(s.basis);
    t.position = if s.position == UiPosition::Absolute {
        tf::Position::Absolute
    } else {
        tf::Position::Relative
    };
}

/// Insets and `fill` sizes of an absolutely positioned item.
fn absolute_item(t: &mut tf::Style, s: &UiStyle) {
    let side = |v: Option<f32>| {
        v.map_or(
            tf::LengthPercentageAuto::auto(),
            tf::LengthPercentageAuto::length,
        )
    };
    t.inset = tf::Rect {
        left: side(s.inset.left),
        right: side(s.inset.right),
        top: side(s.inset.top),
        bottom: side(s.inset.bottom),
    };
    if s.width == UiLength::Fill {
        t.size.width = tf::Dimension::percent(1.0);
    }
    if s.height == UiLength::Fill {
        t.size.height = tf::Dimension::percent(1.0);
    }
}

/// Sizing of an in-flow item according to the kind of parent it sits in.
fn flow_item(t: &mut tf::Style, s: &UiStyle, parent: Parent) {
    let fixed = |l: UiLength| matches!(l, UiLength::Pixels(_) | UiLength::Percent(_));
    match parent {
        Parent::Overlay | Parent::Grid => {
            if parent == Parent::Overlay {
                let first = tf::Line {
                    start: tf::GridPlacement::Line(1.into()),
                    end: tf::GridPlacement::Auto,
                };
                t.grid_column = first.clone();
                t.grid_row = first;
            } else {
                t.grid_column = placement(s.grid_column);
                t.grid_row = placement(s.grid_row);
            }
            if s.width == UiLength::Fill {
                fill_cross(&mut t.justify_self, &mut t.size.width);
            }
            if s.height == UiLength::Fill {
                fill_cross(&mut t.align_self, &mut t.size.height);
            }
        }
        Parent::Flex { row } => {
            let (main, cross) = if row {
                (s.width, s.height)
            } else {
                (s.height, s.width)
            };
            if main == UiLength::Fill {
                if s.basis == UiLength::Auto {
                    t.flex_basis = tf::Dimension::length(0.0);
                }
                t.flex_grow = s.grow.unwrap_or(1.0);
                t.flex_shrink = s.shrink.unwrap_or(1.0);
                let min = if row {
                    &mut t.min_size.width
                } else {
                    &mut t.min_size.height
                };
                if min.is_auto() {
                    *min = tf::LengthPercentageAuto::length(0.0);
                }
            } else {
                t.flex_grow = s.grow.unwrap_or(0.0);
                t.flex_shrink = s.shrink.unwrap_or(if fixed(main) { 0.0 } else { 1.0 });
            }
            if cross == UiLength::Fill {
                let size = if row {
                    &mut t.size.height
                } else {
                    &mut t.size.width
                };
                fill_cross(&mut t.align_self, size);
            }
        }
        Parent::Template { horizontal, extent } => {
            let (main, cross) = if horizontal {
                (&mut t.size.width, &mut t.size.height)
            } else {
                (&mut t.size.height, &mut t.size.width)
            };
            *main = tf::Dimension::length(extent);
            *cross = tf::Dimension::auto();
            t.flex_basis = tf::Dimension::auto();
            t.flex_grow = 0.0;
            t.flex_shrink = 0.0;
            t.align_self = Some(tf::AlignItems::STRETCH);
        }
    }
}

/// `fill` on an axis where the parent aligns items: stretch unless the node
/// chose its own alignment, then take the full containing size instead.
fn fill_cross(alignment: &mut Option<tf::AlignItems>, size: &mut tf::Dimension) {
    if alignment.is_some() {
        *size = tf::Dimension::percent(1.0);
    } else {
        *alignment = Some(tf::AlignItems::STRETCH);
    }
}
