//! What a binding wants a widget property to be, and what the widget holds now.
use super::{
    UiStringResolver,
    context::walk,
    template::{TemplateContext, binding_text},
};
use crate::ui_tree::{MAX_VIRTUAL_ITEMS, UiBindProperty, UiBinding, UiNode, UiWidget, parse_path};
use serde_json::{Number, Value};

/// The normalized value `binding` wants its property to have, or `None`
/// while the data has no value at its `path` yet.
pub(super) fn evaluate_binding(
    binding: &UiBinding,
    data: &Value,
    resolver: Option<&dyn UiStringResolver>,
) -> Option<Value> {
    let segments = parse_path(&binding.path).ok()?;
    let primary = walk(data, &segments);
    let cx = TemplateContext {
        data,
        primary,
        item: None,
    };
    match binding.property {
        UiBindProperty::Text => {
            primary?;
            binding_text(binding, &cx, resolver, false).map(Value::String)
        }
        UiBindProperty::Value => {
            let f = primary?.as_f64().filter(|f| f.is_finite())?;
            Number::from_f64(f).map(Value::Number)
        }
        UiBindProperty::Checked | UiBindProperty::Visible | UiBindProperty::Enabled => {
            match primary? {
                Value::Bool(b) => Some(Value::Bool(*b)),
                Value::Number(n) => Some(Value::Bool(n.as_f64() != Some(0.0))),
                _ => None,
            }
        }
        UiBindProperty::Selected => match primary? {
            Value::Null => Some(Value::Null),
            Value::Number(n) => n.as_u64().map(|v| Value::Number(v.into())),
            _ => None,
        },
        UiBindProperty::ItemCount => {
            let count = match primary? {
                Value::Array(a) => a.len() as u64,
                Value::Object(o) => o.len() as u64,
                Value::Number(n) => n.as_u64()?,
                _ => return None,
            };
            Some(Value::Number(
                count.min(u64::from(MAX_VIRTUAL_ITEMS)).into(),
            ))
        }
        UiBindProperty::ItemText => None,
    }
}

/// The value of a two-way property as it currently stands in the widget.
pub(super) fn read_widget(node: &UiNode, property: UiBindProperty) -> Option<Value> {
    use UiBindProperty as P;
    match (property, &node.widget) {
        (P::Text, UiWidget::TextInput { text, .. }) => Some(Value::String(text.clone())),
        (P::Value, UiWidget::Slider { value, .. }) => {
            // Shortest decimal text keeps 0.3 as 0.3 instead of 0.30000001192.
            value
                .to_string()
                .parse::<f64>()
                .ok()
                .and_then(Number::from_f64)
                .map(Value::Number)
        }
        (P::Checked, UiWidget::Toggle { checked, .. }) => Some(Value::Bool(*checked)),
        (
            P::Selected,
            UiWidget::Dropdown { selected, .. }
            | UiWidget::List { selected, .. }
            | UiWidget::VirtualList { selected, .. },
        ) => Some(selected.map_or(Value::Null, |s| Value::Number(s.into()))),
        (P::Selected, UiWidget::Tabs { selected, .. }) => Some(Value::Number((*selected).into())),
        _ => None,
    }
}
