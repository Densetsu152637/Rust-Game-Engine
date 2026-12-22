//! What a data binding shows in a widget: storing a bound value into its node, and the
//! per-item text source of virtual lists that draw extraction reads.
use super::component::UiBindProperty;
use crate::ui_tree::{MAX_UI_TEXT, MAX_VIRTUAL_ITEMS, UiNode, UiWidget, markup};
use serde_json::Value;
use std::sync::Arc;

fn clip_text(mut text: String, limit: usize) -> String {
    if text.len() > limit {
        text.truncate(text.floor_char_boundary(limit));
    }
    text
}

/// Store a normalized binding value into the widget or node. `spare` is how
/// many bytes the root's text budget still has room for: bound text is cut to
/// its slot plus that, so a binding cannot make the root invalid.
///
/// # Panics
/// Panics for a slider or progress node with `min > max` or a NaN bound.
#[doc(hidden)]
pub fn apply_value(node: &mut UiNode, property: UiBindProperty, value: &Value, spare: usize) {
    use UiBindProperty as P;
    match property {
        P::Text => {
            let text = value.as_str().unwrap_or_default().to_owned();
            let cap = |current: &str| MAX_UI_TEXT.min(current.len().saturating_add(spare));
            match &mut node.widget {
                UiWidget::Label { text: t }
                | UiWidget::Button { text: t, .. }
                | UiWidget::Toggle { text: t, .. } => *t = clip_text(text, cap(t)),
                // Bound markup is run-time data nobody validated: a cut or
                // malformed tag shows literally instead of failing the frame.
                UiWidget::RichLabel { markup } => *markup = markup::fit_markup(&text, cap(markup)),
                UiWidget::TextInput {
                    text: t,
                    max_length,
                    caret,
                    anchor,
                    multiline,
                    ..
                } => {
                    // `maxLength` counts characters; the value is bounded in bytes too.
                    let max_bytes = cap(t);
                    let mut bytes = 0;
                    let cleaned: String = text
                        .chars()
                        .map(|c| if c == '\n' && !*multiline { ' ' } else { c })
                        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                        .take(*max_length as usize)
                        .take_while(|c| {
                            bytes += c.len_utf8();
                            bytes <= max_bytes
                        })
                        .collect();
                    let chars = cleaned.chars().count() as u32;
                    *caret = (*caret).min(chars);
                    *anchor = (*anchor).min(chars);
                    *t = cleaned;
                }
                _ => {}
            }
        }
        P::Value => {
            if let Some(f) = value.as_f64().map(|f| f as f32).filter(|f| f.is_finite()) {
                match &mut node.widget {
                    UiWidget::Slider {
                        value: v, min, max, ..
                    }
                    | UiWidget::Progress {
                        value: v, min, max, ..
                    } => *v = f.clamp(*min, *max),
                    _ => {}
                }
            }
        }
        P::Checked => {
            if let (UiWidget::Toggle { checked, .. }, Some(b)) = (&mut node.widget, value.as_bool())
            {
                *checked = b;
            }
        }
        P::Selected => apply_selected(&mut node.widget, value),
        P::Visible => node.visible = value.as_bool().unwrap_or(node.visible),
        P::Enabled => node.enabled = value.as_bool().unwrap_or(node.enabled),
        P::ItemCount => {
            if let (
                UiWidget::VirtualList {
                    item_count,
                    selected,
                    ..
                },
                Some(count),
            ) = (&mut node.widget, value.as_u64())
            {
                *item_count = count.min(u64::from(MAX_VIRTUAL_ITEMS)) as u32;
                if selected.is_some_and(|s| s >= *item_count) {
                    *selected = None;
                }
            }
        }
        P::ItemText => {}
    }
}

/// Applies a bound selection index to the widgets that have one.
fn apply_selected(widget: &mut UiWidget, value: &Value) {
    let index = value.as_u64().map(|v| v.min(u64::from(u32::MAX)) as u32);
    match widget {
        UiWidget::Dropdown {
            selected, options, ..
        } => *selected = index.filter(|i| (*i as usize) < options.len()),
        UiWidget::List { selected, .. } => *selected = index,
        UiWidget::VirtualList {
            selected,
            item_count,
            ..
        } => *selected = index.filter(|i| i < item_count),
        UiWidget::Tabs {
            selected, labels, ..
        } => {
            if let Some(i) = index {
                *selected = i.min(labels.len().saturating_sub(1) as u32);
            }
        }
        _ => {}
    }
}

impl UiNode {
    /// Copy of this node showing `text` (labels, buttons, toggles, rich labels).
    #[doc(hidden)]
    pub fn with_bound_text(&self, text: String) -> Self {
        let mut node = self.clone();
        apply_value(
            &mut node,
            UiBindProperty::Text,
            &Value::String(text),
            MAX_UI_TEXT,
        );
        node
    }
}

/// Text of virtual-list template nodes for an item (render-time hook).
pub trait UiItemTextSource: Send + Sync {
    /// The text of item `index` of the virtual list, for the label `node`.
    fn text(&self, node: &str, item: u32) -> Option<String>;
}

/// Optional per-item text source carried by
/// [`UiRenderState`](crate::ui_tree::UiRenderState).
#[derive(Clone, Default)]
pub struct UiItemTexts(Option<Arc<dyn UiItemTextSource>>);

impl UiItemTexts {
    /// Creates a source over the given item data.
    pub fn new(source: Arc<dyn UiItemTextSource>) -> Self {
        Self(Some(source))
    }
    /// The text of item `index`.
    pub fn text(&self, node: &str, item: u32) -> Option<String> {
        self.0.as_ref()?.text(node, item)
    }
    /// Whether there is no item text.
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
}

impl std::fmt::Debug for UiItemTexts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "UiItemTexts(source)"
        } else {
            "UiItemTexts(none)"
        })
    }
}

impl PartialEq for UiItemTexts {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
