//! Operations that change properties of existing nodes, bindings or the root.
use super::{nodes::*, patch::*, *};
use serde_json::{Map, Value, json};

/// Keys [`UiOp::SetNode`] may patch.
const NODE_PATCH_KEYS: [&str; 4] = ["visible", "enabled", "tooltip", "nav"];
/// Keys [`UiOp::SetRoot`] may patch.
const ROOT_PATCH_KEYS: [&str; 5] = ["layer", "visible", "enabled", "theme", "reducedMotion"];

/// [`UiOp::SetWidget`].
pub(super) fn set_widget(root: &mut UiRoot, id: &str, patch: &Map<String, Value>) -> Result<()> {
    check_patch(patch)?;
    let node = node_mut(root, id)?;
    let current =
        serde_json::to_value(&node.widget).map_err(|e| op_error("ui.op.widget", e.to_string()))?;
    let mut patch = patch.clone();
    let base = match patch.remove("kind") {
        Some(Value::String(kind)) if current["kind"] != json!(kind) => default_widget_json(&kind)?,
        Some(Value::String(_)) | None => current,
        Some(_) => return Err(op_error("ui.op.widget", "`kind` is a string")),
    };
    let mut merged = base;
    merge_patch(&mut merged, &Value::Object(patch));
    node.widget = widget_from_json(merged)?;
    Ok(())
}

/// [`UiOp::SetStyle`].
pub(super) fn set_style(root: &mut UiRoot, id: &str, patch: &Map<String, Value>) -> Result<()> {
    check_patch(patch)?;
    let node = node_mut(root, id)?;
    let mut style =
        serde_json::to_value(&node.style).map_err(|e| op_error("ui.op.style", e.to_string()))?;
    merge_patch(&mut style, &Value::Object(patch.clone()));
    node.style =
        serde_json::from_value(style).map_err(|e| op_error("ui.op.style", e.to_string()))?;
    Ok(())
}

/// [`UiOp::SetNode`].
pub(super) fn set_node(root: &mut UiRoot, id: &str, patch: &Map<String, Value>) -> Result<()> {
    check_patch(patch)?;
    if let Some(key) = patch
        .keys()
        .find(|k| !NODE_PATCH_KEYS.contains(&k.as_str()))
    {
        return Err(op_error(
            "ui.op.field",
            format!(
                "set_node cannot patch `{key}` (allowed: {})",
                NODE_PATCH_KEYS.join(", ")
            ),
        ));
    }
    let node = node_mut(root, id)?;
    let mut value =
        serde_json::to_value(&*node).map_err(|e| op_error("ui.op.node", e.to_string()))?;
    merge_patch(&mut value, &Value::Object(patch.clone()));
    *node = serde_json::from_value(value).map_err(|e| op_error("ui.op.node", e.to_string()))?;
    Ok(())
}

/// [`UiOp::SetAccessibility`].
pub(super) fn set_accessibility(
    root: &mut UiRoot,
    id: &str,
    accessibility: Option<&Value>,
) -> Result<()> {
    let parsed = match accessibility {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            serde_json::from_value::<UiAccessibility>(value.clone())
                .map_err(|e| op_error("ui.op.accessibility", e.to_string()))?,
        ),
    };
    node_mut(root, id)?.accessibility = parsed;
    Ok(())
}

/// [`UiOp::SetBinding`].
pub(super) fn set_binding(
    root: &mut UiRoot,
    node: &str,
    property: &UiBindProperty,
    binding: Option<&Map<String, Value>>,
) -> Result<()> {
    let slot = root
        .bindings
        .iter()
        .position(|b| b.node == *node && b.property == *property);
    match binding {
        None => {
            if let Some(slot) = slot {
                root.bindings.remove(slot);
            }
        }
        Some(fields) => {
            check_patch(fields)?;
            let mut object = fields.clone();
            object.insert("node".into(), json!(node));
            object.insert(
                "property".into(),
                serde_json::to_value(property)
                    .map_err(|e| op_error("ui.op.binding", e.to_string()))?,
            );
            let binding: UiBinding = serde_json::from_value(Value::Object(object))
                .map_err(|e| op_error("ui.op.binding", e.to_string()))?;
            match slot {
                Some(slot) => root.bindings[slot] = binding,
                None => root.bindings.push(binding),
            }
        }
    }
    Ok(())
}

/// [`UiOp::SetRoot`].
pub(super) fn set_root(root: &mut UiRoot, patch: &Map<String, Value>) -> Result<()> {
    check_patch(patch)?;
    if let Some(key) = patch
        .keys()
        .find(|k| !ROOT_PATCH_KEYS.contains(&k.as_str()))
    {
        return Err(op_error(
            "ui.op.field",
            format!(
                "set_root cannot patch `{key}` (allowed: {})",
                ROOT_PATCH_KEYS.join(", ")
            ),
        ));
    }
    for (key, value) in patch {
        set_root_field(root, key, value)?;
    }
    Ok(())
}

/// Set one of [`ROOT_PATCH_KEYS`]; `null` restores the default.
fn set_root_field(root: &mut UiRoot, key: &str, value: &Value) -> Result<()> {
    let bad = || op_error("ui.op.field", format!("`{key}` has the wrong type"));
    match (key, value) {
        ("layer", Value::Null) => root.layer = 0,
        ("layer", v) => {
            let n = v.as_i64().ok_or_else(bad)?;
            root.layer = i32::try_from(n).map_err(|_| bad())?;
        }
        ("visible", Value::Null) => root.visible = true,
        ("visible", v) => root.visible = v.as_bool().ok_or_else(bad)?,
        ("enabled", Value::Null) => root.enabled = true,
        ("enabled", v) => root.enabled = v.as_bool().ok_or_else(bad)?,
        ("theme", Value::Null) => root.theme = None,
        ("theme", v) => root.theme = Some(v.as_str().ok_or_else(bad)?.to_owned()),
        ("reducedMotion", Value::Null) => root.reduced_motion = None,
        ("reducedMotion", v) => root.reduced_motion = Some(v.as_bool().ok_or_else(bad)?),
        _ => return Err(bad()),
    }
    Ok(())
}
