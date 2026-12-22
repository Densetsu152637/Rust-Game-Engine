//! JSON merge patches, the patch size limit and widgets built from JSON.
use super::*;
use serde_json::{Map, Value, json};

pub(super) fn check_patch(patch: &Map<String, Value>) -> Result<()> {
    let size = serde_json::to_vec(patch)
        .map(|b| b.len())
        .unwrap_or(usize::MAX);
    if size > MAX_UI_PATCH_BYTES {
        return Err(op_error("ui.op.limit", "A patch is limited to 64 KiB"));
    }
    Ok(())
}

/// Tagged values replace instead of merging.
fn discriminated(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|o| o.contains_key("kind") || o.contains_key("unit"))
}

/// JSON merge patch (see [`UiOp`]).
pub(super) fn merge_patch(target: &mut Value, patch: &Value) {
    let Value::Object(patch) = patch else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(Map::new());
    }
    let Some(object) = target.as_object_mut() else {
        return;
    };
    for (key, value) in patch {
        if value.is_null() {
            object.remove(key);
        } else if value.is_object()
            && !discriminated(value)
            && object.get(key).is_some_and(Value::is_object)
        {
            if let Some(slot) = object.get_mut(key) {
                merge_patch(slot, value);
            }
        } else {
            object.insert(key.clone(), value.clone());
        }
    }
}

/// The merge patch that turns `a` into `b` (objects), the inverse of [`merge_patch`].
pub(in crate::ui_tree) fn make_patch(a: &Value, b: &Value) -> Value {
    let (Value::Object(old), Value::Object(new)) = (a, b) else {
        return b.clone();
    };
    let mut patch = Map::new();
    for key in old.keys().filter(|k| !new.contains_key(*k)) {
        patch.insert(key.clone(), Value::Null);
    }
    for (key, value) in new {
        match old.get(key) {
            Some(previous) if previous == value => {}
            Some(previous)
                if previous.is_object()
                    && value.is_object()
                    && !discriminated(previous)
                    && !discriminated(value) =>
            {
                patch.insert(key.clone(), make_patch(previous, value));
            }
            _ => {
                patch.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(patch)
}

/// Required fields of each kind with placeholder values; everything else
/// takes its serde default, so serialized widgets stay minimal.
pub(super) fn default_widget_json(kind: &str) -> Result<Value> {
    Ok(match kind {
        "container" => json!({"kind": "container"}),
        "label" => json!({"kind": "label", "text": "Label"}),
        "rich_label" => json!({"kind": "rich_label", "markup": "Rich text"}),
        "image" => json!({"kind": "image", "texture": ""}),
        "nine_slice" => json!({"kind": "nine_slice", "texture": "", "slices": [0, 0, 0, 0]}),
        "button" => json!({"kind": "button", "text": "Button"}),
        "toggle" => json!({"kind": "toggle", "text": "Toggle", "checked": false}),
        "slider" => json!({"kind": "slider", "value": 0, "min": 0, "max": 1, "step": 0.01}),
        "progress" => json!({"kind": "progress", "value": 0, "min": 0, "max": 1}),
        "text_input" => json!({"kind": "text_input"}),
        "dropdown" => json!({"kind": "dropdown", "options": []}),
        "scroll_view" => json!({"kind": "scroll_view"}),
        "list" => json!({"kind": "list"}),
        "virtual_list" => {
            json!({"kind": "virtual_list", "itemCount": 0, "itemExtent": 32, "template": ""})
        }
        "tabs" => json!({"kind": "tabs", "labels": ["Tab 1"]}),
        "modal_dialog" => json!({"kind": "modal_dialog"}),
        other => {
            return Err(op_error(
                "ui.op.widget",
                format!("Unknown widget kind `{other}`"),
            ));
        }
    })
}

pub(super) fn widget_from_json(value: Value) -> Result<UiWidget> {
    serde_json::from_value(value).map_err(|e| op_error("ui.op.widget", e.to_string()))
}

pub(super) fn widget_from_spec(spec: &Value) -> Result<UiWidget> {
    let (kind, fields) = match spec {
        Value::Null => ("container".to_owned(), Map::new()),
        Value::String(kind) => (kind.clone(), Map::new()),
        Value::Object(object) => {
            check_patch(object)?;
            let kind = object
                .get("kind")
                .and_then(Value::as_str)
                .ok_or_else(|| op_error("ui.op.widget", "A widget object needs a `kind`"))?;
            let mut fields = object.clone();
            fields.remove("kind");
            (kind.to_owned(), fields)
        }
        _ => {
            return Err(op_error(
                "ui.op.widget",
                "`widget` is a kind name or an object with a `kind`",
            ));
        }
    };
    let mut base = default_widget_json(&kind)?;
    merge_patch(&mut base, &Value::Object(fields));
    widget_from_json(base)
}
