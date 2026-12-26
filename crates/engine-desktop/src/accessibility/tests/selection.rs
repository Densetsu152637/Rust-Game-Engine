use super::*;
use accesskit::{TextPosition, TextSelection};
use engine_project::ui_tree::{UiAccessStatus, UiTextEvent};

fn field(value: &str, secret: bool) -> (GameUi, [(String, UiRoot); 1]) {
    let (mut ui, mut roots) = built();
    let field = UiNode::text_input("name", "Name", 32);
    let mut input = at(field, 0.0, 150.0, 180.0, 40.0);
    if let UiWidget::TextInput {
        text,
        multiline,
        password,
        ..
    } = &mut input.widget
    {
        *text = value.to_owned();
        *multiline = value.contains('\n');
        *password = secret;
    }
    roots[0].1.tree.nodes.push(input);
    tick(&mut ui, &mut roots, &ActionFrame::default());
    (ui, roots)
}

fn name() -> NodeId {
    access_node_id(&AccessId::node("hud", "name"))
}

fn find(update: &TreeUpdate, id: NodeId) -> &Node {
    &update.nodes.iter().find(|(key, _)| *key == id).unwrap().1
}

fn select(range: TextSelection) -> ActionRequest {
    ActionRequest {
        action: Action::SetTextSelection,
        target_tree: TreeId::ROOT,
        target_node: name(),
        data: Some(ActionData::SetTextSelection(range)),
    }
}

#[test]
fn only_tree_updates_reference_synthetic_text_runs() {
    let (ui, _) = field("é\n🦀", false);
    let tree = ui.accessibility_tree().unwrap();
    let standalone = access_node(tree.find("hud", "name").unwrap(), tree);
    assert_eq!(standalone.value(), Some("é\n🦀"));
    assert!(standalone.children().is_empty());
    assert!(standalone.text_selection().is_none());
    assert!(!standalone.supports_action(Action::SetTextSelection));

    let update = access_tree_update(&tree.diff(None), tree, &window(), false);
    let input = find(&update, name());
    assert_eq!(input.children().len(), 2);
    for child in input.children() {
        assert_eq!(find(&update, *child).role(), Role::TextRun);
    }
    let range = input.text_selection().unwrap();
    for endpoint in [range.anchor, range.focus] {
        assert!(input.children().contains(&endpoint.node));
        let run = find(&update, endpoint.node);
        assert!(endpoint.character_index <= run.character_lengths().len());
    }
}

#[test]
fn backward_multibyte_selection_round_trips_without_replacing_text() {
    let (mut ui, mut roots) = field("Aé🦀Z", false);
    let before = ui.accessibility_tree().unwrap().clone();
    let full = access_tree_update(&before.diff(None), &before, &window(), false);
    let input = find(&full, name());
    assert!(input.supports_action(Action::SetTextSelection));
    let node = input.children()[0];
    assert_eq!(find(&full, node).role(), Role::TextRun);
    assert_eq!(find(&full, node).character_lengths(), &[1, 2, 4, 1]);
    let at = |character_index| TextPosition {
        node,
        character_index,
    };
    let range = TextSelection {
        anchor: at(3),
        focus: at(1),
    };
    let mut invalid = range;
    invalid.focus = at(5);
    assert!(access_action_request(&select(invalid), &before).is_none());
    invalid.focus.node = name();
    invalid.focus.character_index = 1;
    assert!(access_action_request(&select(invalid), &before).is_none());

    ui.request_access(access_action_request(&select(range), &before).unwrap())
        .unwrap();
    let events = ui
        .tick(&mut roots, [640, 360], &ActionFrame::default())
        .unwrap();
    assert!(events.is_empty());
    let tree = ui.accessibility_tree().unwrap();
    let delta = access_tree_update(&tree.diff(Some(&before)), tree, &window(), false);
    assert_eq!(delta.focus, name());
    assert_eq!(find(&delta, name()).text_selection(), Some(&range));
    assert_eq!(find(&delta, node).value(), Some("Aé🦀Z"));

    ui.push_text_event(UiTextEvent::Commit("X".into())).unwrap();
    tick(&mut ui, &mut roots, &ActionFrame::default());
    let tree = ui.accessibility_tree().unwrap();
    let edited = access_tree_update(&tree.diff(None), tree, &window(), false);
    assert_eq!(find(&edited, node).value(), Some("AXZ"));
}

#[test]
fn rejects_a_range_invalidated_by_a_queued_edit() {
    let (mut ui, mut roots) = field("abc", false);
    let tree = ui.accessibility_tree().unwrap();
    let update = access_tree_update(&tree.diff(None), tree, &window(), false);
    let pos = TextPosition {
        node: find(&update, name()).children()[0],
        character_index: 2,
    };
    let stale = select(TextSelection {
        anchor: pos,
        focus: pos,
    });
    let request = access_action_request(&stale, tree).unwrap();
    ui.request_access(UiAccessRequest {
        target: request.target.clone(),
        action: UiAccessAction::SetText("é".into()),
    })
    .unwrap();
    ui.request_access(request).unwrap();
    tick(&mut ui, &mut roots, &ActionFrame::default());
    let outcomes = ui.take_access_outcomes();
    assert_eq!(outcomes[0].status, UiAccessStatus::Applied);
    assert_eq!(outcomes[1].status, UiAccessStatus::Rejected);
    let tree = ui.accessibility_tree().unwrap();
    let input = tree.find("hud", "name").unwrap();
    assert_eq!(input.text_selection, Some((1, 1)));
}

#[test]
fn final_empty_line_and_password_have_distinct_accessibility_contracts() {
    let (ui, _) = field("é\n", false);
    let tree = ui.accessibility_tree().unwrap();
    let update = access_tree_update(&tree.diff(None), tree, &window(), false);
    let lines = find(&update, name()).children();
    assert_eq!(lines.len(), 2);
    assert_eq!(find(&update, lines[1]).value(), Some(""));
    let range = TextSelection {
        anchor: TextPosition {
            node: lines[0],
            character_index: 1,
        },
        focus: TextPosition {
            node: lines[1],
            character_index: 0,
        },
    };
    assert_eq!(
        access_action_request(&select(range), tree).unwrap().action,
        UiAccessAction::SetTextSelection {
            anchor: 1,
            caret: 2
        }
    );

    let (ui, _) = field("secret", true);
    let tree = ui.accessibility_tree().unwrap();
    let update = access_tree_update(&tree.diff(None), tree, &window(), false);
    let input = find(&update, name());
    assert!(input.children().is_empty());
    assert!(input.text_selection().is_none());
    assert!(!input.supports_action(Action::SetTextSelection));
    assert!(access_action_request(&select(range), tree).is_none());
}
