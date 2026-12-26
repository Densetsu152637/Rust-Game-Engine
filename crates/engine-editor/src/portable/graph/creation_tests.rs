use super::*;
use crate::portable::tests::{Host, fixture};
use std::fs;

#[test]
fn failed_registration_preserves_catalog_and_existing_files() {
    let dir = fixture();
    let manifest = dir.path().join("project.json");
    let mut controller = EditorController::new(Box::new(Host));
    controller.open(&manifest, false).unwrap();
    controller.create_behavior_tree("first").unwrap();
    let before = fs::read(&manifest).unwrap();
    let first = dir.path().join("graph-first.json");
    let original = fs::read(&first).unwrap();
    assert!(controller.create_behavior_tree("first").is_err());
    let occupied = dir.path().join("graph-other.json");
    fs::write(&occupied, "unrelated").unwrap();
    for name in ["other", "", "../outside", "a/b"] {
        assert!(controller.create_behavior_tree(name).is_err());
    }
    assert_eq!(fs::read(&first).unwrap(), original);
    assert_eq!(fs::read(&occupied).unwrap(), b"unrelated");

    // Force candidate validation to fail after the new file has been published.
    fs::write(&first, "invalid graph").unwrap();
    assert!(controller.create_behavior_tree("second").is_err());
    assert!(!dir.path().join("graph-second.json").exists());
    assert_eq!(fs::read(&first).unwrap(), b"invalid graph");
    assert_eq!(fs::read(&manifest).unwrap(), before);
    let assets = &controller.document().unwrap().project().assets;
    assert_eq!(assets.len(), 1);
    assert!(assets.contains_key("first"));

    fs::write(&first, original).unwrap();
    let changed = [before.as_slice(), b" "].concat();
    fs::write(&manifest, &changed).unwrap();
    assert!(controller.create_behavior_tree("second").is_err());
    assert_eq!(fs::read(&manifest).unwrap(), changed);
    assert!(!dir.path().join("graph-second.json").exists());
}

#[test]
fn create_close_and_reopen_from_assets() {
    use eframe::App;

    let dir = fixture();
    let manifest = dir.path().join("project.json");
    let mut controller = EditorController::new(Box::new(Host));
    controller.open(&manifest, false).unwrap();
    let mut app = PortableEditor::new(controller);
    app.renderer = Some(OffscreenSprites::headless(640, 360, RenderLimits::default()).unwrap());
    app.graph_name = "patrol".into();
    let ctx = egui::Context::default();
    let frame = |app: &mut PortableEditor, events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.ui(ui, &mut eframe::Frame::_new_kittest()),
        );
        output.textures_delta.clear();
        output
    };
    let click = |app: &mut PortableEditor, label: &str| {
        let output = frame(app, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(t) if t.galley.job.text == label => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing {label}"));
        for pressed in [true, false] {
            frame(
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
    };
    click(&mut app, "Graph");
    click(&mut app, "Create behavior tree");
    assert_eq!(app.graph.as_ref().unwrap().asset, "patrol");
    assert!(!app.graph_is_dirty());
    assert!(app.controller.document().unwrap().changed_file().is_none());
    click(&mut app, "Close graph");
    assert!(app.graph.is_none());
    app.controller.reload(false).unwrap();
    click(&mut app, "Open graph patrol");
    let tab = app.graph.unwrap();
    assert_eq!(tab.asset, "patrol");
    assert!(tab.session.diagnostics().is_empty());
    assert!(tab.session.document().node("wait").is_some());
}
