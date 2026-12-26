//! Map the editor's scalar offsets to line-local AccessKit text positions.
use super::*;
use accesskit::{TextPosition, TextSelection};

struct Run<'a> {
    id: NodeId,
    text: &'a str,
    start: usize,
    end: usize,
}

fn runs(node: &AccessNode) -> impl Iterator<Item = Run<'_>> {
    let text = match &node.value {
        Some(AccessValue::Text(value)) => value.as_str(),
        _ => "",
    };
    let field = node.id.numeric();
    let mut start = 0;
    // A trailing newline needs its own empty successor for the final caret.
    text.split_inclusive('\n')
        .chain((text.is_empty() || text.ends_with('\n')).then_some(""))
        .enumerate()
        .map(move |(line, text)| {
            let end = start + text.chars().count();
            let run = Run {
                id: NodeId(field ^ (line as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)),
                text,
                start,
                end,
            };
            start = end;
            run
        })
}

impl Run<'_> {
    fn position(&self, index: u32) -> Option<TextPosition> {
        let index = index as usize;
        if index == self.end && self.text.ends_with('\n') {
            return None;
        }
        (self.start..=self.end)
            .contains(&index)
            .then(|| TextPosition {
                node: self.id,
                character_index: index - self.start,
            })
    }

    fn offset(&self, pos: TextPosition) -> Option<u32> {
        if self.id != pos.node || pos.character_index > self.end - self.start {
            return None;
        }
        u32::try_from(self.start + pos.character_index).ok()
    }
}

pub(super) fn append_runs(node: &AccessNode, parent: &mut Node, nodes: &mut Vec<(NodeId, Node)>) {
    let Some((anchor, caret)) = node.text_selection else {
        return;
    };
    if node.actions.contains(&AccessAction::SetTextSelection) {
        parent.add_action(Action::SetTextSelection);
    }
    let mut fixed = None;
    let mut moving = None;
    for run in runs(node) {
        fixed = fixed.or_else(|| run.position(anchor));
        moving = moving.or_else(|| run.position(caret));
        let mut child = Node::new(Role::TextRun);
        child.set_value(run.text);
        let lengths: Vec<_> = run.text.chars().map(|ch| ch.len_utf8() as u8).collect();
        child.set_character_lengths(lengths);
        parent.push_child(run.id);
        nodes.push((run.id, child));
    }
    if let (Some(anchor), Some(focus)) = (fixed, moving) {
        parent.set_text_selection(TextSelection { anchor, focus });
    }
}

pub(super) fn request(node: &AccessNode, range: &TextSelection) -> Option<UiAccessAction> {
    if !node.actions.contains(&AccessAction::SetTextSelection) {
        return None;
    }
    Some(UiAccessAction::SetTextSelection {
        anchor: runs(node).find_map(|run| run.offset(range.anchor))?,
        caret: runs(node).find_map(|run| run.offset(range.focus))?,
    })
}
