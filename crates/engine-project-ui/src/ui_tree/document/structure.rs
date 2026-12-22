//! Operations that change which nodes exist, their order or their IDs.
use super::{nodes::*, patch::*, *};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// [`UiOp::AddNode`].
pub(super) fn add_node(
    root: &mut UiRoot,
    id: &str,
    widget: &Value,
    parent: Option<&str>,
    index: Option<usize>,
    node: Option<&Map<String, Value>>,
) -> Result<()> {
    check_id(id)?;
    let nodes = &mut root.tree.nodes;
    if nodes.iter().any(|n| n.id == *id) {
        return Err(op_error(
            "ui.op.duplicate_id",
            format!("A node with ID `{id}` exists"),
        ));
    }
    if let Some(parent) = parent {
        position(nodes, parent)?;
    }
    let widget = widget_from_spec(widget)?;
    let mut object = node.cloned().unwrap_or_default();
    check_patch(&object)?;
    if let Some(key) = ["id", "parent", "widget"]
        .into_iter()
        .find(|k| object.contains_key(*k))
    {
        return Err(op_error(
            "ui.op.field",
            format!("`node.{key}` is set through the operation's own field"),
        ));
    }
    object.insert("id".into(), json!(id));
    if let Some(parent) = parent {
        object.insert("parent".into(), json!(parent));
    }
    object.insert(
        "widget".into(),
        serde_json::to_value(&widget).map_err(|e| op_error("ui.op.widget", e.to_string()))?,
    );
    let node: UiNode = serde_json::from_value(Value::Object(object))
        .map_err(|e| op_error("ui.op.node", e.to_string()))?;
    insert_block(nodes, vec![node], parent, index)?;
    Ok(())
}

/// [`UiOp::RemoveNode`]; returns the removed IDs.
pub(super) fn remove_node(root: &mut UiRoot, id: &str) -> Result<Vec<String>> {
    let nodes = &mut root.tree.nodes;
    let members: BTreeSet<String> = subtree(nodes, position(nodes, id)?)
        .into_iter()
        .map(|i| nodes[i].id.clone())
        .collect();
    nodes.retain(|n| !members.contains(&n.id));
    for node in nodes.iter_mut() {
        for target in nav_targets_mut(node) {
            if target.as_ref().is_some_and(|t| members.contains(t)) {
                *target = None;
            }
        }
    }
    root.bindings.retain(|b| !members.contains(&b.node));
    Ok(members.into_iter().collect())
}

/// [`UiOp::MoveNode`].
pub(super) fn move_node(
    root: &mut UiRoot,
    id: &str,
    parent: Option<&Option<String>>,
    index: Option<usize>,
) -> Result<()> {
    if parent.is_none() && index.is_none() {
        return Err(op_error(
            "ui.op.invalid",
            "move_node needs `parent` and/or `index`",
        ));
    }
    let nodes = &mut root.tree.nodes;
    let at = position(nodes, id)?;
    let members = subtree(nodes, at);
    let new_parent: Option<String> = match parent {
        None => nodes[at].parent.clone(),
        Some(None) => None,
        Some(Some(parent)) => {
            let target = position(nodes, parent)?;
            if members.contains(&target) {
                return Err(op_error(
                    "ui.op.cycle",
                    format!("Cannot move `{id}` into itself or its own subtree"),
                ));
            }
            Some(parent.clone())
        }
    };
    let member_set: BTreeSet<usize> = members.iter().copied().collect();
    let mut block = Vec::with_capacity(members.len());
    let mut rest = Vec::with_capacity(nodes.len() - members.len());
    for (i, node) in std::mem::take(nodes).into_iter().enumerate() {
        if member_set.contains(&i) {
            block.push(node);
        } else {
            rest.push(node);
        }
    }
    *nodes = rest;
    if let Some(moved) = block.iter_mut().find(|n| n.id == *id) {
        moved.parent = new_parent.clone();
    }
    // The moved node must lead the block so `index` addresses it.
    if let Some(first) = block.iter().position(|n| n.id == *id) {
        block.swap(0, first);
    }
    insert_block(nodes, block, new_parent.as_deref(), index)?;
    Ok(())
}

/// [`UiOp::RenameNode`].
pub(super) fn rename_node(root: &mut UiRoot, id: &str, new_id: &str) -> Result<()> {
    check_id(new_id)?;
    let nodes = &mut root.tree.nodes;
    position(nodes, id)?;
    if id == new_id {
        return Err(op_error("ui.op.invalid", "The new ID equals the old one"));
    }
    if nodes.iter().any(|n| n.id == *new_id) {
        return Err(op_error(
            "ui.op.duplicate_id",
            format!("A node with ID `{new_id}` exists"),
        ));
    }
    for node in nodes.iter_mut() {
        if node.id == *id {
            node.id = new_id.to_owned();
        }
        if node.parent.as_deref() == Some(id) {
            node.parent = Some(new_id.to_owned());
        }
        for target in nav_targets_mut(node) {
            if target.as_deref() == Some(id) {
                *target = Some(new_id.to_owned());
            }
        }
        if let UiWidget::VirtualList { template, .. } = &mut node.widget
            && template == id
        {
            *template = new_id.to_owned();
        }
    }
    for binding in &mut root.bindings {
        if binding.node == *id {
            binding.node = new_id.to_owned();
        }
    }
    Ok(())
}

/// [`UiOp::DuplicateNode`].
pub(super) fn duplicate(
    root: &mut UiRoot,
    id: &str,
    new_id: Option<&str>,
    parent: Option<&Option<String>>,
    index: Option<usize>,
    report: &mut UiOpReport,
) -> Result<()> {
    let nodes = &mut root.tree.nodes;
    let at = position(nodes, id)?;
    let members = subtree(nodes, at);
    if nodes.len() + members.len() > MAX_UI_NODES {
        return Err(op_error(
            "ui.op.limit",
            format!("A UI root holds at most {MAX_UI_NODES} nodes"),
        ));
    }
    let mut taken: BTreeSet<String> = nodes.iter().map(|n| n.id.clone()).collect();
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for &member in &members {
        let old = nodes[member].id.clone();
        let fresh = match new_id {
            Some(wanted) if member == at => {
                check_id(wanted)?;
                if taken.contains(wanted) {
                    return Err(op_error(
                        "ui.op.duplicate_id",
                        format!("A node with ID `{wanted}` exists"),
                    ));
                }
                wanted.to_owned()
            }
            _ => fresh_id(&old, &taken),
        };
        taken.insert(fresh.clone());
        map.insert(old, fresh);
    }
    let original_parent = nodes[at].parent.clone();
    let new_parent: Option<String> = match parent {
        None => original_parent.clone(),
        Some(None) => None,
        Some(Some(parent)) => {
            position(nodes, parent)?;
            Some(parent.clone())
        }
    };
    let index = index.or_else(|| {
        (parent.is_none()).then(|| {
            children_of(nodes, original_parent.as_deref())
                .iter()
                .position(|i| *i == at)
                .map_or(0, |p| p + 1)
        })
    });
    let remap = |value: &mut Option<String>| {
        if let Some(mapped) = value.as_ref().and_then(|v| map.get(v)) {
            *value = Some(mapped.clone());
        }
    };
    let mut block = Vec::with_capacity(members.len());
    for &member in &members {
        let mut copy = nodes[member].clone();
        copy.id = map[&copy.id].clone();
        if member == at {
            copy.parent = new_parent.clone();
        } else {
            remap(&mut copy.parent);
        }
        for target in nav_targets_mut(&mut copy) {
            remap(target);
        }
        if let UiWidget::VirtualList { template, .. } = &mut copy.widget
            && let Some(mapped) = map.get(template.as_str())
        {
            *template = mapped.clone();
        }
        block.push(copy);
    }
    // The copy of the original leads the block so `index` addresses it.
    if let Some(first) = block.iter().position(|n| n.id == map[id]) {
        block.swap(0, first);
    }
    insert_block(nodes, block, new_parent.as_deref(), index)?;
    let copies: Vec<UiBinding> = root
        .bindings
        .iter()
        .filter(|b| map.contains_key(&b.node))
        .map(|b| {
            let mut copy = b.clone();
            copy.node = map[&b.node].clone();
            copy
        })
        .collect();
    root.bindings.extend(copies);
    report.ids = vec![map[id].clone()];
    report.id_map = map;
    Ok(())
}
