//! Operation dispatch and atomic batch application.
use super::{edit::*, nodes::*, structure::*, *};

/// Prefix an error with the failing operation, keeping its code.
fn context(error: Error, index: usize, name: &str) -> Error {
    let (code, message) = error
        .diagnostics
        .first()
        .map(|d| (d.code.clone(), d.message.clone()))
        .unwrap_or_else(|| ("ui.op.invalid".into(), "operation failed".into()));
    Error::new(&code, format!("op {index} ({name}): {message}"))
}

fn apply_op(root: &mut UiRoot, op: &UiOp) -> Result<UiOpReport> {
    let mut report = UiOpReport {
        op: op.name().to_owned(),
        ..Default::default()
    };
    match op {
        UiOp::AddNode {
            id,
            widget,
            parent,
            index,
            node,
        } => {
            add_node(root, id, widget, parent.as_deref(), *index, node.as_ref())?;
            report.ids = vec![id.clone()];
        }
        UiOp::RemoveNode { id } => report.ids = remove_node(root, id)?,
        UiOp::MoveNode { id, parent, index } => {
            move_node(root, id, parent.as_ref(), *index)?;
            report.ids = vec![id.clone()];
        }
        UiOp::DuplicateNode {
            id,
            new_id,
            parent,
            index,
        } => duplicate(
            root,
            id,
            new_id.as_deref(),
            parent.as_ref(),
            *index,
            &mut report,
        )?,
        UiOp::RenameNode { id, new_id } => {
            rename_node(root, id, new_id)?;
            report.ids = vec![new_id.clone()];
            report.id_map.insert(id.clone(), new_id.clone());
        }
        UiOp::SetWidget { id, patch } => {
            set_widget(root, id, patch)?;
            report.ids = vec![id.clone()];
        }
        UiOp::SetStyle { id, patch } => {
            set_style(root, id, patch)?;
            report.ids = vec![id.clone()];
        }
        UiOp::SetNode { id, patch } => {
            set_node(root, id, patch)?;
            report.ids = vec![id.clone()];
        }
        UiOp::SetClasses { id, classes } => {
            node_mut(root, id)?.classes = classes.clone();
            report.ids = vec![id.clone()];
        }
        UiOp::SetAccessibility { id, accessibility } => {
            set_accessibility(root, id, accessibility.as_ref())?;
            report.ids = vec![id.clone()];
        }
        UiOp::SetBindings { bindings } => {
            root.bindings = bindings.clone();
        }
        UiOp::SetBinding {
            node,
            property,
            binding,
        } => {
            set_binding(root, node, property, binding.as_ref())?;
            report.ids = vec![node.clone()];
        }
        UiOp::SetRoot { patch } => set_root(root, patch)?,
    }
    Ok(report)
}

/// Apply one operation to a copy of `root` without validating the result.
pub(in crate::ui_tree) fn apply_one(root: &UiRoot, op: &UiOp) -> Result<UiRoot> {
    let mut work = root.clone();
    apply_op(&mut work, op)?;
    Ok(work)
}

/// Apply `ops` to a copy of `root`, validate the result and return it with one
/// report per operation. `root` is never modified; any failure returns the
/// error of the first failing operation (or of the final validation).
///
/// # Errors
///
/// `ui.op.limit` for more than [`MAX_UI_OPS`] operations, the error of the first operation that
/// fails (the message names its index), or the validation error of the edited document.
pub fn apply_ops(root: &UiRoot, ops: &[UiOp]) -> Result<(UiRoot, Vec<UiOpReport>)> {
    if ops.len() > MAX_UI_OPS {
        return Err(op_error(
            "ui.op.limit",
            format!("At most {MAX_UI_OPS} operations per batch"),
        ));
    }
    let mut work = root.clone();
    let mut reports = Vec::with_capacity(ops.len());
    for (i, op) in ops.iter().enumerate() {
        reports.push(apply_op(&mut work, op).map_err(|e| context(e, i, op.name()))?);
    }
    work.validate().map_err(|e| {
        let (code, message) = e
            .diagnostics
            .first()
            .map(|d| (d.code.clone(), d.message.clone()))
            .unwrap_or_default();
        Error::new(&code, format!("The edited document is invalid: {message}"))
    })?;
    Ok((work, reports))
}
