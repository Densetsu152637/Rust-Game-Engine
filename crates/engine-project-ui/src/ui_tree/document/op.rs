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
        /// ID of the new node.
        id: String,
        /// Kind name, or an object with a `kind` and fields.
        #[serde(default)]
        widget: Value,
        /// Parent node; absent puts the node at the top level.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        /// Position among the siblings; absent appends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        /// Further node fields.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node: Option<Map<String, Value>>,
    },
    /// Remove a node and its subtree, with the bindings and navigation
    /// overrides that referred to it.
    RemoveNode {
        /// The node to remove.
        id: String,
    },
    /// Reparent and/or reorder a node with its subtree. `parent` absent keeps
    /// the parent, `null` makes the node top level. `index` is the final
    /// position among the new siblings.
    MoveNode {
        /// The node to move.
        id: String,
        /// New parent: absent keeps it, `null` makes the node top level.
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        parent: Option<Option<String>>,
        /// Final position among the new siblings.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// Copy a node and its subtree with fresh IDs (`<id>_copy`, `<id>_copy2`,
    /// ...). References inside the copy (navigation, virtual-list template,
    /// bindings) point at the copy. The copy follows the original by default.
    DuplicateNode {
        /// The node to copy.
        id: String,
        /// ID of the copy; absent picks a free `<id>_copy` name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_id: Option<String>,
        /// Parent of the copy: absent keeps the original's, `null` is the top level.
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        parent: Option<Option<String>>,
        /// Position among the siblings.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// Change a node ID and every reference to it (children's `parent`,
    /// navigation overrides, virtual-list `template`, bindings).
    RenameNode {
        /// The current ID.
        id: String,
        /// The new ID.
        new_id: String,
    },
    /// Patch the widget. A `kind` that differs from the current one switches
    /// the widget to that kind's defaults before the patch applies.
    SetWidget {
        /// The node.
        id: String,
        /// Merge patch of the widget.
        patch: Map<String, Value>,
    },
    /// Patch the node style (fields of [`UiStyle`], camelCase).
    SetStyle {
        /// The node.
        id: String,
        /// Merge patch of the style.
        patch: Map<String, Value>,
    },
    /// Patch `visible`, `enabled`, `tooltip` or `nav`.
    SetNode {
        /// The node.
        id: String,
        /// Merge patch of the node fields.
        patch: Map<String, Value>,
    },
    /// Replace the class list.
    SetClasses {
        /// The node.
        id: String,
        /// The new class list.
        classes: Vec<String>,
    },
    /// Replace the accessibility overrides; `null` clears them.
    SetAccessibility {
        /// The node.
        id: String,
        /// The new overrides.
        accessibility: Option<Value>,
    },
    /// Replace all data bindings of the root.
    SetBindings {
        /// The new binding list.
        bindings: Vec<UiBinding>,
    },
    /// Upsert (object) or remove (`null`) the binding of one node property.
    /// The object holds the other [`UiBinding`] fields (`path`, `mode`, ...).
    SetBinding {
        /// The node.
        node: String,
        /// The bound property.
        property: UiBindProperty,
        /// The binding fields; `null` removes the binding.
        binding: Option<Map<String, Value>>,
    },
    /// Patch `layer`, `visible`, `enabled`, `theme` or `reducedMotion`.
    SetRoot {
        /// Merge patch of the root fields.
        patch: Map<String, Value>,
    },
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
    ///
    /// # Errors
    ///
    /// `ui.op.invalid` for a value that is not an array of operations, `ui.op.limit` past [`MAX_UI_OPS`].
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
    /// The `op` name of the applied operation.
    pub op: String,
    /// Node IDs the operation created or edited (the new IDs after a rename).
    pub ids: Vec<String>,
    /// Old to new ID for `rename_node` and `duplicate_node`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub id_map: BTreeMap<String, String>,
}
