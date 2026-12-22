use super::super::tests::{Host, fixture};
use super::*;

fn launcher(data: &Path) -> Launcher {
    Launcher::new(
        EditorController::new(Box::new(Host)),
        RecentProjects::load(Some(data.join("recent.json"))),
    )
}

fn pass(app: &mut Launcher, ctx: &egui::Context, events: Vec<egui::Event>) {
    use eframe::App;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 800.0),
        )),
        events,
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| app.ui(ui, &mut eframe::Frame::_new_kittest()));
    // This input test has no egui GPU backend to consume texture updates.
    output.textures_delta.clear();
}

fn click(app: &mut Launcher, ctx: &egui::Context, pos: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    pass(app, ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
    pass(app, ctx, vec![button(false)]);
}

/// Types `path` into the field and presses the open button.
fn submit(app: &mut Launcher, ctx: &egui::Context, path: &Path) {
    pass(app, ctx, vec![]);
    let [field, open] = app.control_rects.unwrap();
    click(app, ctx, field.center());
    pass(
        app,
        ctx,
        vec![egui::Event::Text(path.to_str().unwrap().to_owned())],
    );
    click(app, ctx, open.center());
}

#[test]
fn typing_a_manifest_path_opens_the_project_and_records_it() {
    let project = fixture();
    let data = tempfile::tempdir().unwrap();
    let manifest = project.path().join("project.json");
    let mut app = launcher(data.path());
    submit(&mut app, &egui::Context::default(), &manifest);
    let editor = app.editor.as_ref().unwrap();
    assert!(editor.controller.document().is_some());
    assert!(editor.error.is_empty(), "{}", editor.error);
    assert_eq!(
        RecentProjects::load(Some(data.path().join("recent.json"))).entries(),
        [std::fs::canonicalize(&manifest).unwrap()]
    );
}

#[test]
fn a_manifest_that_does_not_load_keeps_the_launcher_and_the_recent_list() {
    let data = tempfile::tempdir().unwrap();
    let manifest = data.path().join("project.json");
    std::fs::write(&manifest, "not a project").unwrap();
    let mut app = launcher(data.path());
    submit(&mut app, &egui::Context::default(), &manifest);
    assert!(app.editor.is_none());
    assert!(app.controller.is_some());
    assert!(!app.error.is_empty());
    assert!(!data.path().join("recent.json").exists());
}

#[test]
fn a_cancelled_dialog_leaves_the_launcher_usable() {
    let data = tempfile::tempdir().unwrap();
    let mut app = launcher(data.path());
    app.dialog = Some(Box::pin(std::future::ready(None)));
    pass(&mut app, &egui::Context::default(), vec![]);
    assert!(app.dialog.is_none());
    assert!(app.editor.is_none());
    assert!(app.error.is_empty());
}
