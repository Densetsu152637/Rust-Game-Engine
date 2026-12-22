//! The operation vocabulary ([`UiOp`]) and what one operation did ([`UiOpReport`]).
use super::*;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

fn present<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// One document edit. Serialized as `{"op": "<snake_case name>", ...}`.
///
/// Patches are JSON merge patches (RFC 7386 with one rule: an object that
/// carries a `kind` or `unit` discriminator replaces instead of merging, so
/// tagged values such as `{"unit":"percent","value":0.5}` stay well formed).
/// `null` resets a field to its default.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiOp {
    /// Insert a node. `widget` is a kind name (`"button"`) or an object with a
    /// `kind` plus fields laid over that kind's defaults. `node` may carry
    /// `style`, `visible`, `enabled`, `classes`, `tooltip`, `nav`, `accessibility`.
    AddNode {
        id: String,
        #[serde(default)]
        widget: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        /// Position among the siblings; absent appends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node: Option<Map<String, Value>>,
    },
    /// Remove a node and its subtree, with the bindings and navigation
    /// overrides that referred to it.
    RemoveNode { id: String },
    /// Reparent and/or reorder a node with its subtree. `parent` absent keeps
    /// the parent, `null` makes the node top level. `index` is the final
    /// position among the new siblings.
    MoveNode {
        id: String,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        parent: Option<Option<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// Copy a node and its subtree with fresh IDs (`<id>_copy`, `<id>_copy2`,
    /// ...). References inside the copy (navigation, virtual-list template,
    /// bindings) point at the copy. The copy follows the original by default.
    DuplicateNode {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_id: Option<String>,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        parent: Option<Option<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// Change a node ID and every reference to it (children's `parent`,
    /// navigation overrides, virtual-list `template`, bindings).
    RenameNode { id: String, new_id: String },
    /// Patch the widget. A `kind` that differs from the current one switches
    /// the widget to that kind's defaults before the patch applies.
    SetWidget {
        id: String,
        patch: Map<String, Value>,
    },
    /// Patch the node style (fields of [`UiStyle`], camelCase).
    SetStyle {
        id: String,
        patch: Map<String, Value>,
    },
    /// Patch `visible`, `enabled`, `tooltip` or `nav`.
    SetNode {
        id: String,
        patch: Map<String, Value>,
    },
    /// Replace the class list.
    SetClasses { id: String, classes: Vec<String> },
    /// Replace the accessibility overrides; `null` clears them.
    SetAccessibility {
        id: String,
        accessibility: Option<Value>,
    },
    /// Replace all data bindings of the root.
    SetBindings { bindings: Vec<UiBinding> },
    /// Upsert (object) or remove (`null`) the binding of one node property.
    /// The object holds the other [`UiBinding`] fields (`path`, `mode`, ...).
    SetBinding {
        node: String,
        property: UiBindProperty,
        binding: Option<Map<String, Value>>,
    },
    /// Patch `layer`, `visible`, `enabled`, `theme` or `reducedMotion`.
    SetRoot { patch: Map<String, Value> },
}

impl UiOp {
    /// The `op` value.
    pub fn name(&self) -> &'static str {
        match self {
            Self::AddNode { .. } => "add_node",
            Self::RemoveNode { .. } => "remove_node",
            Self::MoveNode { .. } => "move_node",
            Self::DuplicateNode { .. } => "duplicate_node",
            Self::RenameNode { .. } => "rename_node",
            Self::SetWidget { .. } => "set_widget",
            Self::SetStyle { .. } => "set_style",
            Self::SetNode { .. } => "set_node",
            Self::SetClasses { .. } => "set_classes",
            Self::SetAccessibility { .. } => "set_accessibility",
            Self::SetBindings { .. } => "set_bindings",
            Self::SetBinding { .. } => "set_binding",
            Self::SetRoot { .. } => "set_root",
        }
    }

    /// Parse an array of operations (see [`MAX_UI_OPS`]).
    pub fn parse_all(value: &Value) -> Result<Vec<UiOp>> {
        let items = value
            .as_array()
            .ok_or_else(|| op_error("ui.op.invalid", "Operations must be a JSON array"))?;
        if items.len() > MAX_UI_OPS {
            return Err(op_error(
                "ui.op.limit",
                format!("At most {MAX_UI_OPS} operations per batch"),
            ));
        }
        items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                serde_json::from_value::<UiOp>(item.clone())
                    .map_err(|e| op_error("ui.op.invalid", format!("op {i}: {e}")))
            })
            .collect()
    }
}

/// What one applied operation did.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct UiOpReport {
    pub op: String,
    /// Node IDs the operation created or edited (the new IDs after a rename).
    pub ids: Vec<String>,
    /// Old to new ID for `rename_node` and `duplicate_node`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub id_map: BTreeMap<String, String>,
}
