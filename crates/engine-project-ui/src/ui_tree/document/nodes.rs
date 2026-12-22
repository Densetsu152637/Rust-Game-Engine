//! Lookups and edits on the flat, parent-linked node list.
use super::*;
use std::collections::BTreeSet;

/// Vector indices of `index` and its descendants, in vector order.
pub(super) fn subtree(nodes: &[UiNode], index: usize) -> Vec<usize> {
    let mut members: BTreeSet<&str> = BTreeSet::from([nodes[index].id.as_str()]);
    loop {
        let before = members.len();
        for node in nodes {
            if node.parent.as_deref().is_some_and(|p| members.contains(p)) {
                members.insert(&node.id);
            }
        }
        if members.len() == before {
            break;
        }
    }
    nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| members.contains(n.id.as_str()))
        .map(|(i, _)| i)
        .collect()
}

/// Vector indices of the children of `parent` (`None`: top level), in order.
pub(super) fn children_of(nodes: &[UiNode], parent: Option<&str>) -> Vec<usize> {
    nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.parent.as_deref() == parent)
        .map(|(i, _)| i)
        .collect()
}

/// Insert `block` so its first node lands at sibling `index` of `parent`.
pub(super) fn insert_block(
    nodes: &mut Vec<UiNode>,
    block: Vec<UiNode>,
    parent: Option<&str>,
    index: Option<usize>,
) -> Result<()> {
    let siblings = children_of(nodes, parent);
    let at = match index {
        Some(i) if i > siblings.len() => {
            return Err(op_error(
                "ui.op.index",
                format!("Index {i} is past the {} siblings", siblings.len()),
            ));
        }
        Some(i) if i < siblings.len() => siblings[i],
        _ => match (siblings.last(), parent) {
            (Some(last), _) => subtree(nodes, *last).last().copied().unwrap_or(*last) + 1,
            (None, Some(parent)) => position(nodes, parent)? + 1,
            (None, None) => nodes.len(),
        },
    };
    nodes.splice(at..at, block);
    if nodes.len() > MAX_UI_NODES {
        return Err(op_error(
            "ui.op.limit",
            format!("A UI root holds at most {MAX_UI_NODES} nodes"),
        ));
    }
    Ok(())
}

pub(super) fn fresh_id(base: &str, taken: &BTreeSet<String>) -> String {
    for n in 1.. {
        let suffix = if n == 1 {
            "_copy".to_owned()
        } else {
            format!("_copy{n}")
        };
        let stem = &base[..base.floor_char_boundary(128 - suffix.len())];
        let candidate = format!("{stem}{suffix}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!("an unused copy suffix exists")
}

pub(super) fn nav_targets_mut(node: &mut UiNode) -> [&mut Option<String>; 4] {
    let nav = &mut node.nav;
    [&mut nav.up, &mut nav.down, &mut nav.left, &mut nav.right]
}

pub(super) fn node_mut<'a>(root: &'a mut UiRoot, id: &str) -> Result<&'a mut UiNode> {
    root.tree
        .nodes
        .iter_mut()
        .find(|n| n.id == id)
        .ok_or_else(|| unknown(id))
}
