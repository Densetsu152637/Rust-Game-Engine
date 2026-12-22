//! UI authoring document: one [`UiRoot`] (plus an optional theme) edited
//! through a small, serializable operation vocabulary (`docs/ui-authoring.md`).
//!
//! The editor domain and the MCP `ui_edit` tool share [`UiOp`]. A batch of
//! operations is applied to a copy of the root, validated once as a whole and
//! then committed as ONE undo step; a failing operation or an invalid result
//! leaves the document untouched. Undo and redo restore stored snapshots, so
//! the serialized root is byte-identical to the state before the edit.

use super::*;

mod apply;
mod edit;
mod editor;
mod nodes;
mod op;
mod patch;
mod structure;

pub(super) use apply::apply_one;
pub use apply::apply_ops;
pub use editor::{UiChange, UiChangeKind, UiDocument};
pub use op::{UiOp, UiOpReport};
pub(super) use patch::make_patch;

/// Operations accepted per batch.
pub const MAX_UI_OPS: usize = 1024;
/// Serialized size limit of one patch, widget spec or binding.
pub const MAX_UI_PATCH_BYTES: usize = 65536;
/// Undo steps kept by default.
pub const DEFAULT_UI_HISTORY: usize = 128;
/// Largest configurable undo depth.
pub const MAX_UI_HISTORY: usize = 1024;

/// `kind` values of [`UiWidget`], in declaration order.
pub const UI_WIDGET_KINDS: [&str; 15] = [
    "container",
    "label",
    "rich_label",
    "image",
    "nine_slice",
    "button",
    "toggle",
    "slider",
    "progress",
    "text_input",
    "dropdown",
    "scroll_view",
    "list",
    "virtual_list",
    "tabs",
];

fn op_error(code: &str, message: impl Into<String>) -> Error {
    Error::new(code, message)
}

fn unknown(id: &str) -> Error {
    op_error("ui.op.unknown_node", format!("No UI node with ID `{id}`"))
}

fn check_id(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 128 {
        return Err(op_error(
            "ui.op.invalid_id",
            "A node ID is 1 to 128 bytes long",
        ));
    }
    Ok(())
}

fn position(nodes: &[UiNode], id: &str) -> Result<usize> {
    nodes
        .iter()
        .position(|n| n.id == id)
        .ok_or_else(|| unknown(id))
}
