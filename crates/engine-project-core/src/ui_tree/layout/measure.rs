//! What text a widget shows and how much room it takes.
use super::{DROPDOWN_ARROW, PASSWORD_MASK, TOGGLE_INDENT};
use crate::ui_tree::{
    UiNode, UiTextBackend, UiTextKind, UiTextMetrics, UiTree, UiWidget, text::UiTextRequest,
};
use std::borrow::Cow;
use taffy as tf;

/// Text shown by a widget for measurement and rendering, plus horizontal
/// chrome and the minimum number of lines.
#[doc(hidden)]
pub fn display_text(node: &UiNode) -> Option<(Cow<'_, str>, UiTextKind, f32, u32)> {
    match &node.widget {
        UiWidget::Label { text } | UiWidget::Button { text, .. } => {
            Some((text.into(), UiTextKind::Plain, 0.0, 0))
        }
        UiWidget::Toggle { text, .. } => Some((text.into(), UiTextKind::Plain, TOGGLE_INDENT, 0)),
        UiWidget::RichLabel { markup } => Some((markup.into(), UiTextKind::Markup, 0.0, 0)),
        UiWidget::TextInput {
            text: value,
            placeholder,
            password,
            ..
        } => Some((
            if value.is_empty() {
                placeholder.into()
            } else if *password {
                mask(value).into()
            } else {
                value.into()
            },
            UiTextKind::Plain,
            0.0,
            1,
        )),
        UiWidget::Dropdown {
            options,
            selected,
            placeholder,
            ..
        } => Some((
            selected
                .and_then(|s| options.get(s as usize))
                .unwrap_or(placeholder)
                .into(),
            UiTextKind::Plain,
            DROPDOWN_ARROW,
            1,
        )),
        _ => None,
    }
}

pub(in crate::ui_tree) fn mask(value: &str) -> String {
    std::iter::repeat_n(PASSWORD_MASK, value.chars().count()).collect()
}

/// The measure request of a node's text.
#[doc(hidden)]
pub fn text_request<'a>(
    node: &'a UiNode,
    text: &'a str,
    kind: UiTextKind,
    max_width: Option<f32>,
) -> UiTextRequest<'a> {
    UiTextRequest {
        text,
        kind,
        font: &node.style.font,
        scale: node.style.font_scale,
        color: node.style.foreground,
        max_width,
    }
}

pub(super) fn measure(
    tree: &UiTree,
    index: usize,
    backend: &dyn UiTextBackend,
    known: tf::Size<Option<f32>>,
    available: tf::Size<tf::AvailableSpace>,
) -> tf::Size<f32> {
    if let (Some(width), Some(height)) = (known.width, known.height) {
        return tf::Size { width, height };
    }
    let node = &tree.nodes[index];
    let Some((text, kind, chrome, min_lines)) = display_text(node) else {
        return tf::Size::ZERO;
    };
    let wraps = !matches!(
        node.widget,
        UiWidget::TextInput {
            multiline: false,
            ..
        } | UiWidget::Dropdown { .. }
    );
    let measured = |max_width: Option<f32>| {
        backend
            .measure(&text_request(node, &text, kind, max_width))
            .unwrap_or_default()
    };
    let metrics = match available.width {
        _ if !wraps => measured(None),
        tf::AvailableSpace::Definite(w) => measured(Some((w - chrome).max(0.0))),
        tf::AvailableSpace::MaxContent => measured(None),
        tf::AvailableSpace::MinContent => {
            let widest = measured(None).min_width;
            UiTextMetrics {
                width: widest,
                ..measured(Some(widest))
            }
        }
    };
    tf::Size {
        width: known.width.unwrap_or(metrics.width + chrome),
        height: known
            .height
            .unwrap_or(metrics.height.max(min_lines as f32 * metrics.line_height)),
    }
}
