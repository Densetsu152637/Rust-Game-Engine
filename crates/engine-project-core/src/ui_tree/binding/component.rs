//! Authored data bindings (`UiRoot.bindings`) and the `engine.UiData` component: their
//! paths, format templates, size limits and validation.
use crate::{
    Error, Result,
    ui_tree::{root::UiNode, selector, tree::Hierarchy, widget::UiWidget},
};
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Bindings per root.
pub const MAX_UI_BINDINGS: usize = 512;
/// Longest binding path, in bytes.
pub const MAX_BIND_PATH: usize = 128;
/// Most segments of a binding path.
pub const MAX_BIND_SEGMENTS: usize = 16;
/// Longest format string.
pub const MAX_BIND_FORMAT: usize = 256;
/// Most message arguments.
pub const MAX_BIND_ARGS: usize = 8;
/// Estimated memory of one data context.
pub const MAX_DATA_BYTES: usize = 16 << 20;
/// Deepest nesting of bound data.
pub const MAX_DATA_DEPTH: usize = 16;
/// Longest string value.
pub const MAX_DATA_STRING: usize = 65536;
/// Longest array and most object keys.
pub const MAX_DATA_ITEMS: usize = 1_000_000;

/// An error about a binding.
#[doc(hidden)]
pub fn bind_error(message: impl Into<String>) -> Error {
    Error::new("ui.bind.invalid", message)
}

/// An error about a binding path.
#[doc(hidden)]
pub fn path_error(path: &str, why: &str) -> Error {
    let head: String = path.chars().take(48).collect();
    Error::new("ui.bind.path", format!("Path `{head}`: {why}"))
}

/// One step of a data path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiPathSegment {
    /// An object key.
    Key(String),
    /// An array index.
    Index(usize),
}

fn key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

/// Parse `a.b[2].c`: a key, then `.key` or `[index]` steps. Keys use
/// `[A-Za-z0-9_-]`; at most 128 bytes and 16 segments.
///
/// # Errors
/// Returns `ui.bind.invalid` for a malformed or too long path.
pub fn parse_path(text: &str) -> Result<Vec<UiPathSegment>> {
    if text.is_empty() || text.len() > MAX_BIND_PATH {
        return Err(path_error(text, "empty or longer than 128 bytes"));
    }
    let chars: Vec<char> = text.chars().collect();
    let mut segments = vec![];
    let mut i = 0;
    let key = |i: &mut usize| -> Option<String> {
        let start = *i;
        while *i < chars.len() && key_char(chars[*i]) {
            *i += 1;
        }
        (*i > start).then(|| chars[start..*i].iter().collect())
    };
    segments.push(UiPathSegment::Key(
        key(&mut i).ok_or_else(|| path_error(text, "must start with a key"))?,
    ));
    while i < chars.len() {
        match chars[i] {
            '.' => {
                i += 1;
                segments.push(UiPathSegment::Key(
                    key(&mut i).ok_or_else(|| path_error(text, "empty key after `.`"))?,
                ));
            }
            '[' => {
                i += 1;
                let start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if i == start || i >= chars.len() || chars[i] != ']' || i - start > 7 {
                    return Err(path_error(text, "bad [index]"));
                }
                let index: usize = chars[start..i]
                    .iter()
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0);
                i += 1;
                segments.push(UiPathSegment::Index(index));
            }
            c => return Err(path_error(text, &format!("unexpected character `{c}`"))),
        }
    }
    if segments.len() > MAX_BIND_SEGMENTS {
        return Err(path_error(text, "more than 16 segments"));
    }
    Ok(segments)
}

/// Estimated memory of `value`, checking depth and size bounds.
///
/// # Errors
/// Returns `ui.bind.invalid` when a depth or size limit is exceeded.
#[doc(hidden)]
pub fn measure(value: &Value, depth: usize) -> Result<usize> {
    if depth > MAX_DATA_DEPTH {
        return Err(bind_error("Data value nests deeper than 16 levels"));
    }
    Ok(match value {
        Value::Null | Value::Bool(_) => 8,
        Value::Number(_) => 16,
        Value::String(s) => {
            if s.len() > MAX_DATA_STRING {
                return Err(bind_error("Data string longer than 64 KiB"));
            }
            16 + s.len()
        }
        Value::Array(items) => {
            if items.len() > MAX_DATA_ITEMS {
                return Err(bind_error("Data array longer than 1,000,000 items"));
            }
            let mut total = 16;
            for item in items {
                total += measure(item, depth + 1)?;
            }
            total
        }
        Value::Object(map) => {
            if map.len() > MAX_DATA_ITEMS {
                return Err(bind_error("Data object with more than 1,000,000 keys"));
            }
            let mut total = 16;
            for (key, item) in map {
                total += 16 + key.len() + measure(item, depth + 1)?;
            }
            total
        }
    })
}

/// Which widget property a binding drives.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum UiBindProperty {
    /// Label/rich label/button/toggle text or text-input value.
    Text,
    /// Slider or progress value.
    Value,
    /// Toggle state.
    Checked,
    /// Dropdown, list, virtual list or tab selection (`null` clears it).
    Selected,
    /// Whether the node is shown.
    Visible,
    /// Whether the node is enabled.
    Enabled,
    /// Virtual-list item count from an array length or a number.
    ItemCount,
    /// Text of each virtual-list template node, per item.
    ItemText,
}

/// Direction of a binding.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiBindMode {
    /// The data drives the widget.
    #[default]
    OneWay,
    /// Input widgets also write user changes back into the data.
    TwoWay,
}

fn is_one_way(mode: &UiBindMode) -> bool {
    *mode == UiBindMode::OneWay
}

/// Connects one property of one node to a data path.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct UiBinding {
    /// ID of the bound node.
    pub node: String,
    /// Bound property.
    pub property: UiBindProperty,
    /// Data path; for `itemText` the array of items.
    pub path: String,
    /// One-way or two-way.
    #[serde(default, skip_serializing_if = "is_one_way")]
    pub mode: UiBindMode,
    /// Template with `{path}`, `{path:.2}`, `{}` (this binding's value),
    /// `{.field}`/`{#}` for item text, and `{{`/`}}` escapes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Message key resolved through
    /// `engine_project::ui_tree::UiStringResolver`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Named message arguments: name to data path (item-relative for `itemText`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, String>,
    /// Path of the text inside each item (`itemText` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_path: Option<String>,
}

impl UiBinding {
    /// A one-way binding of `property` of `node` to `path`.
    pub fn one_way(
        node: impl Into<String>,
        property: UiBindProperty,
        path: impl Into<String>,
    ) -> Self {
        Self {
            node: node.into(),
            property,
            path: path.into(),
            mode: UiBindMode::OneWay,
            format: None,
            message: None,
            args: BTreeMap::new(),
            item_path: None,
        }
    }

    /// A two-way binding of `property` of `node` to `path`.
    pub fn two_way(
        node: impl Into<String>,
        property: UiBindProperty,
        path: impl Into<String>,
    ) -> Self {
        Self {
            mode: UiBindMode::TwoWay,
            ..Self::one_way(node, property, path)
        }
    }

    /// Sets the format string.
    pub fn with_format(mut self, format: impl Into<String>) -> Self {
        self.format = Some(format.into());
        self
    }

    /// Sets a message key and its arguments.
    pub fn with_message(
        mut self,
        key: impl Into<String>,
        args: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        self.message = Some(key.into());
        self.args = args.into_iter().collect();
        self
    }

    /// Sets the per-item path of an `itemText` binding.
    pub fn with_item_path(mut self, path: impl Into<String>) -> Self {
        self.item_path = Some(path.into());
        self
    }

    fn validate(&self, nodes: &[UiNode], hierarchy: &Hierarchy) -> Result<()> {
        let Some(&index) = hierarchy.index.get(&self.node) else {
            return Err(bind_error(format!(
                "Binding targets unknown node {}",
                self.node
            )));
        };
        parse_path(&self.path)?;
        let widget = &nodes[index].widget;
        use UiBindProperty as P;
        let compatible = match self.property {
            P::Text => matches!(
                widget,
                UiWidget::Label { .. }
                    | UiWidget::RichLabel { .. }
                    | UiWidget::Button { .. }
                    | UiWidget::Toggle { .. }
                    | UiWidget::TextInput { .. }
            ),
            P::Value => matches!(widget, UiWidget::Slider { .. } | UiWidget::Progress { .. }),
            P::Checked => matches!(widget, UiWidget::Toggle { .. }),
            P::Selected => matches!(
                widget,
                UiWidget::Dropdown { .. }
                    | UiWidget::List { .. }
                    | UiWidget::VirtualList { .. }
                    | UiWidget::Tabs { .. }
            ),
            P::Visible | P::Enabled => true,
            P::ItemCount => matches!(widget, UiWidget::VirtualList { .. }),
            P::ItemText => {
                matches!(
                    widget,
                    UiWidget::Label { .. }
                        | UiWidget::RichLabel { .. }
                        | UiWidget::Button { .. }
                        | UiWidget::Toggle { .. }
                ) && hierarchy
                    .ancestors(index)
                    .any(|a| matches!(nodes[a].widget, UiWidget::VirtualList { .. }))
            }
        };
        if !compatible {
            return Err(bind_error(format!(
                "Binding property {:?} does not fit node {} ({})",
                self.property,
                self.node,
                selector::kind_name(widget)
            )));
        }
        if self.mode == UiBindMode::TwoWay {
            let writable = match self.property {
                P::Text => matches!(widget, UiWidget::TextInput { .. }),
                P::Value => matches!(widget, UiWidget::Slider { .. }),
                P::Checked | P::Selected => true,
                _ => false,
            };
            if !writable || self.format.is_some() || self.message.is_some() || !self.args.is_empty()
            {
                return Err(bind_error(format!(
                    "Two-way binding on node {} needs an input widget, no format and no message",
                    self.node
                )));
            }
        }
        if self.item_path.is_some() && self.property != P::ItemText {
            return Err(bind_error("itemPath is only valid on itemText bindings"));
        }
        if let Some(item_path) = &self.item_path {
            parse_path(item_path)?;
        }
        if let Some(format) = &self.format {
            check_template(format)?;
        }
        if let Some(key) = &self.message
            && (key.is_empty()
                || key.len() > 128
                || !key.chars().all(|c| key_char(c) || matches!(c, '.' | '$')))
        {
            return Err(bind_error("Invalid message key"));
        }
        if self.args.len() > MAX_BIND_ARGS
            || !self.args.iter().all(|(n, p)| {
                !n.is_empty() && n.len() <= 64 && n.chars().all(key_char) && parse_path(p).is_ok()
            })
        {
            return Err(bind_error("Invalid message arguments"));
        }
        Ok(())
    }
}

/// Validate all bindings of a root against its hierarchy.
pub(crate) fn validate_all(
    bindings: &[UiBinding],
    nodes: &[UiNode],
    hierarchy: &Hierarchy,
) -> Result<()> {
    if bindings.len() > MAX_UI_BINDINGS {
        return Err(bind_error("UI root exceeds 512 bindings"));
    }
    let mut seen = BTreeSet::new();
    for binding in bindings {
        binding.validate(nodes, hierarchy)?;
        if !seen.insert((binding.node.as_str(), binding.property as u8)) {
            return Err(bind_error(format!(
                "Node {} binds {:?} more than once",
                binding.node, binding.property
            )));
        }
    }
    Ok(())
}

/// Check a format template's braces, paths and precision specs.
fn check_template(template: &str) -> Result<()> {
    if template.len() > MAX_BIND_FORMAT {
        return Err(bind_error("Format longer than 256 bytes"));
    }
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '{' => {
                let mut inner = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => inner.push(c),
                        None => return Err(bind_error("Unclosed `{` in format")),
                    }
                }
                let (path, spec) = inner
                    .split_once(':')
                    .map_or((inner.as_str(), None), |(p, s)| (p, Some(s)));
                let path_ok = match path {
                    "" | "#" | "." => true,
                    p => parse_path(p.strip_prefix('.').unwrap_or(p)).is_ok(),
                };
                let spec_ok = spec.is_none_or(|s| {
                    s.strip_prefix('.')
                        .is_some_and(|n| n.len() == 1 && n.chars().all(|d| d.is_ascii_digit()))
                });
                if !path_ok || !spec_ok {
                    return Err(bind_error(format!("Bad format placeholder {{{inner}}}")));
                }
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
            }
            '}' => return Err(bind_error("Unescaped `}` in format")),
            _ => {}
        }
    }
    Ok(())
}

/// Authored initial and driven data (`engine.UiData`): top-level keys merge
/// into the `engine_project::ui_tree::UiDataContext` whenever the component changes.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiData {
    /// Format version.
    pub version: u32,
    /// The bound values.
    pub values: Map<String, Value>,
}

impl Default for UiData {
    fn default() -> Self {
        Self {
            version: 1,
            values: Map::new(),
        }
    }
}

impl UiData {
    /// Checks the version, size and depth of the data.
    ///
    /// # Errors
    /// Returns `ui.bind.invalid` when a limit is exceeded.
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(bind_error("Unsupported UiData version"));
        }
        if self.values.len() > 256
            || !self
                .values
                .keys()
                .all(|k| parse_path(k).is_ok_and(|s| s.len() == 1))
        {
            return Err(bind_error(
                "UiData has at most 256 keys named with [A-Za-z0-9_-]",
            ));
        }
        self.values
            .values()
            .try_for_each(|v| measure(v, 0).map(|_| ()))
    }
}
