//! The format template language and the text that bindings show.
use super::{UiStringResolver, context::walk};
use crate::ui_tree::{MAX_BIND_FORMAT, UiBinding, UiItemTextSource, parse_path};
use serde_json::{Number, Value};
use std::{collections::BTreeMap, sync::Arc};

pub(super) fn value_text(value: &Value, precision: Option<usize>) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => number_text(n, precision),
        other => {
            let mut text = other.to_string();
            text.truncate(text.floor_char_boundary(MAX_BIND_FORMAT));
            text
        }
    }
}

fn number_text(n: &Number, precision: Option<usize>) -> String {
    let f = n.as_f64().unwrap_or(0.0);
    if let Some(p) = precision {
        return format!("{f:.p$}");
    }
    if n.is_i64() || n.is_u64() {
        return n.to_string();
    }
    if f.fract() == 0.0 && f.abs() < 1e15 {
        return format!("{}", f as i64);
    }
    format!("{f}")
}

pub(super) struct TemplateContext<'a> {
    pub(super) data: &'a Value,
    /// This binding's own value (`{}`).
    pub(super) primary: Option<&'a Value>,
    /// Current item and its index (`{.field}`, `{#}`).
    pub(super) item: Option<(&'a Value, u32)>,
}

fn expand(inner: &str, cx: &TemplateContext<'_>) -> String {
    let (path, spec) = inner
        .split_once(':')
        .map_or((inner, None), |(p, s)| (p, Some(s)));
    let precision = spec
        .and_then(|s| s.strip_prefix('.'))
        .and_then(|n| n.parse::<usize>().ok());
    let value = match path {
        "" => cx.primary,
        "#" => return cx.item.map(|(_, i)| i.to_string()).unwrap_or_default(),
        "." => cx.item.map(|(v, _)| v),
        p => match p.strip_prefix('.') {
            Some(relative) => cx
                .item
                .and_then(|(v, _)| parse_path(relative).ok().and_then(|s| walk(v, &s))),
            None => parse_path(p).ok().and_then(|s| walk(cx.data, &s)),
        },
    };
    value.map(|v| value_text(v, precision)).unwrap_or_default()
}

fn render_template(template: &str, cx: &TemplateContext<'_>) -> String {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '{' => {
                let mut inner = String::new();
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '}' {
                        closed = true;
                        break;
                    }
                    inner.push(c);
                }
                if closed {
                    out.push_str(&expand(&inner, cx));
                } else {
                    out.push('{');
                    out.push_str(&inner);
                }
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            c => out.push(c),
        }
    }
    out
}

/// The text a `text` or `itemText` binding shows for `primary`.
pub(super) fn binding_text(
    binding: &UiBinding,
    cx: &TemplateContext<'_>,
    resolver: Option<&dyn UiStringResolver>,
    item: bool,
) -> Option<String> {
    if let (Some(key), Some(resolver)) = (&binding.message, resolver) {
        let mut args = BTreeMap::new();
        for (name, path) in &binding.args {
            let found = parse_path(path).ok().and_then(|s| {
                if item {
                    cx.item.and_then(|(v, _)| walk(v, &s))
                } else {
                    walk(cx.data, &s)
                }
            });
            args.insert(name.clone(), found.cloned().unwrap_or(Value::Null));
        }
        if let Some(text) = resolver.resolve(key, &args) {
            return Some(text);
        }
    }
    if let Some(format) = &binding.format {
        return Some(render_template(format, cx));
    }
    cx.primary.map(|v| value_text(v, None))
}

pub(super) struct DataItemText {
    pub(super) data: Arc<Value>,
    pub(super) by_node: BTreeMap<String, UiBinding>,
    pub(super) resolver: Option<Arc<dyn UiStringResolver>>,
}

impl UiItemTextSource for DataItemText {
    fn text(&self, node: &str, item: u32) -> Option<String> {
        let binding = self.by_node.get(node)?;
        let items = walk(&self.data, &parse_path(&binding.path).ok()?)?;
        let element = items.as_array()?.get(item as usize)?;
        let primary = match &binding.item_path {
            Some(path) => walk(element, &parse_path(path).ok()?),
            None => Some(element),
        };
        let cx = TemplateContext {
            data: &self.data,
            primary,
            item: Some((element, item)),
        };
        binding_text(binding, &cx, self.resolver.as_deref(), true)
    }
}
