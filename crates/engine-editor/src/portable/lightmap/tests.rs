use super::super::tests::{Host, fixture};
use super::*;
use crate::{
    LightmapAction, LightmapFailure, LightmapReport, LightmapRequest, LightmapStatus, PlayStatus,
};
use std::{cell::RefCell, path::Path, rc::Rc};

/// What the window asked for, and what the host answers.
struct Calls {
    requests: Vec<LightmapRequest>,
    status: LightmapStatus,
    cancels: usize,
    /// Whether a cancel ends the bake at once.
    stops: bool,
}

struct Baker(Rc<RefCell<Calls>>);

impl PlayHost for Baker {
    fn start(&mut self, _: engine_project::Project) -> Result<()> {
        Ok(())
    }
    fn reload(&mut self, _: engine_project::Project) -> Result<()> {
        Ok(())
    }
    fn cancel_reload(&mut self) -> Result<()> {
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        Ok(())
    }
    fn poll(&mut self) -> Result<PlayStatus> {
        Ok(PlayStatus::Running)
    }
    fn offers_lightmaps(&self) -> bool {
        true
    }
    fn start_lightmaps(&mut self, request: LightmapRequest) -> Result<()> {
        self.0.borrow_mut().requests.push(request);
        Ok(())
    }
    fn poll_lightmaps(&mut self) -> Result<LightmapStatus> {
        Ok(self.0.borrow().status.clone())
    }
    fn cancel_lightmaps(&mut self) -> Result<()> {
        let mut calls = self.0.borrow_mut();
        calls.cancels += 1;
        if calls.stops {
            calls.status = LightmapStatus::Cancelled;
        }
        Ok(())
    }
}

fn running(phase: Phase, permille: u16) -> LightmapStatus {
    LightmapStatus::Running(LightmapProgress { phase, permille })
}

pub(in crate::portable) fn found(state: State) -> LightmapStatus {
    LightmapStatus::Finished(LightmapReport {
        state: Some(state),
        ..LightmapReport::default()
    })
}

fn failed(code: &str, message: &str) -> LightmapStatus {
    LightmapStatus::Failed(LightmapFailure {
        code: code.into(),
        message: message.into(),
    })
}

pub(in crate::portable) const MARKED: &str = r#"{"schema":1,"scene_id":"scene","entities":[{"id":"object","name":"Object","components":{"Transform":{"position":[0,0,0]},"DirectionalLight":{},"LightmapStatic":{}}}]}"#;

const SCREEN: egui::Vec2 = egui::vec2(1280.0, 800.0);

/// The editor with its Lightmaps window open.
pub(in crate::portable) struct Rig {
    pub dir: tempfile::TempDir,
    pub app: PortableEditor,
    ctx: egui::Context,
    calls: Rc<RefCell<Calls>>,
    /// The editor told its window to close, which asks it to close in the next frame.
    close_sent: bool,
    pub size: egui::Vec2,
}

impl Rig {
    pub fn new(marked: bool, status: LightmapStatus) -> Self {
        let dir = fixture();
        if marked {
            std::fs::write(dir.path().join("scene.json"), MARKED).unwrap();
        }
        let calls = Rc::new(RefCell::new(Calls {
            requests: Vec::new(),
            status,
            cancels: 0,
            stops: false,
        }));
        let app = editor(dir.path(), Box::new(Baker(calls.clone())));
        let mut rig = Self {
            dir,
            app,
            ctx: egui::Context::default(),
            calls,
            close_sent: false,
            size: SCREEN,
        };
        rig.app.lightmaps.open = true;
        rig.settle();
        rig
    }

    fn answer(&self, status: LightmapStatus) {
        self.calls.borrow_mut().status = status;
    }

    fn frame(&mut self, events: Vec<egui::Event>, close: bool) -> egui::FullOutput {
        let close = close || std::mem::take(&mut self.close_sent);
        let output = frame_of(&mut self.app, &self.ctx, self.size, events, close);
        self.close_sent = sent(&output, &egui::ViewportCommand::Close);
        output
    }

    /// A new window needs some frames before it is drawn where it can be clicked. A task that the
    /// host has ended also needs the thread that reads the project.
    pub fn settle(&mut self) {
        for _ in 0..4 {
            self.frame(vec![], false);
        }
        let start = std::time::Instant::now();
        while self.app.controller.lightmap_activity() != Activity::Idle
            && !matches!(self.calls.borrow().status, LightmapStatus::Running(_))
        {
            assert!(start.elapsed().as_secs() < 30, "the task must end");
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.frame(vec![], false);
        }
    }

    pub fn shows(&mut self, text: &str) -> bool {
        position(&self.frame(vec![], false), text).is_some()
    }

    /// The middle of a text on screen.
    pub fn place(&mut self, text: &str) -> egui::Pos2 {
        let output = self.frame(vec![], false);
        position(&output, text).unwrap_or_else(|| panic!("no {text:?} on screen"))
    }

    pub fn click(&mut self, text: &str) {
        let pos = self.place(text);
        self.click_at(pos);
        self.settle();
    }

    /// One click within two frames.
    pub fn click_at(&mut self, pos: egui::Pos2) {
        for pressed in [true, false] {
            let button = egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            self.frame(vec![egui::Event::PointerMoved(pos), button], false);
        }
    }

    pub fn press(&mut self, key: egui::Key) {
        for (pressed, repeat) in [(true, false), (true, true), (false, false)] {
            let event = egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat,
                modifiers: Default::default(),
            };
            // Only a held key repeats. Tab would move on twice.
            if !repeat || key != egui::Key::Tab {
                self.frame(vec![event], false);
            }
        }
    }

    /// Moves the keyboard focus with Tab to the button with this text.
    pub fn focus(&mut self, text: &str) {
        let button = self.place(text);
        let reached = (0..80).any(|_| {
            self.press(egui::Key::Tab);
            let focused = self.ctx.memory(|memory| memory.focused());
            let focused = focused.and_then(|id| self.ctx.read_response(id));
            // The 3D view lies behind a window and is much larger.
            focused.is_some_and(|it| it.rect.contains(button) && it.rect.height() < 40.0)
        });
        assert!(reached, "Tab must reach {text:?}");
    }

    /// Answers with one button in every way that can press twice, and calls `check` after each.
    pub fn press_twice(text: &str, new: impl Fn() -> Self, check: impl Fn(&mut Self, &str)) {
        for key in [egui::Key::Enter, egui::Key::Space] {
            let mut rig = new();
            rig.focus(text);
            rig.press(key);
            rig.press(key);
            check(&mut rig, "key");
        }
        for frames_between in [0, 60] {
            let mut rig = new();
            let pos = rig.place(text);
            rig.click_at(pos);
            for _ in 0..frames_between {
                rig.frame(vec![], false);
            }
            rig.click_at(pos);
            check(&mut rig, "mouse");
        }
    }

    /// Runs frames until the project has been read again.
    fn wait(&mut self) {
        let start = std::time::Instant::now();
        while self.app.controller.is_lightmap_busy() {
            assert!(start.elapsed().as_secs() < 30, "the task must end");
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.frame(vec![], false);
        }
    }

    fn headline(&self) -> String {
        display(&self.app.controller).headline
    }

    fn actions(&self) -> Vec<LightmapAction> {
        let calls = self.calls.borrow();
        calls.requests.iter().map(|r| r.action).collect()
    }
}

fn editor(project: &Path, host: Box<dyn PlayHost>) -> PortableEditor {
    let mut controller = EditorController::new(host);
    controller
        .open(project.join("project.json"), false)
        .unwrap();
    let mut app = PortableEditor::new(controller);
    app.renderer = Some(OffscreenSprites::headless(640, 360, RenderLimits::default()).unwrap());
    app
}

fn frame(
    app: &mut PortableEditor,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    close: bool,
) -> egui::FullOutput {
    frame_of(app, ctx, SCREEN, events, close)
}

fn frame_of(
    app: &mut PortableEditor,
    ctx: &egui::Context,
    size: egui::Vec2,
    events: Vec<egui::Event>,
    close: bool,
) -> egui::FullOutput {
    use eframe::App;
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        events,
        ..Default::default()
    };
    if close {
        let window = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        window.events.push(egui::ViewportEvent::Close);
    }
    let mut output = ctx.run_ui(input, |ui| app.ui(ui, &mut eframe::Frame::_new_kittest()));
    // There is no egui GPU backend here to consume texture updates.
    output.textures_delta.clear();
    output
}

/// The middle of the text on screen, if it is there.
fn position(output: &egui::FullOutput, text: &str) -> Option<egui::Pos2> {
    output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::epaint::Shape::Text(found) if found.galley.job.text == text => {
            Some(found.pos + found.galley.size() / 2.0)
        }
        _ => None,
    })
}

fn sent(output: &egui::FullOutput, command: &egui::ViewportCommand) -> bool {
    let mut viewports = output.viewport_output.values();
    viewports.any(|viewport| viewport.commands.contains(command))
}

#[test]
fn a_host_without_the_baker_offers_nothing() {
    let dir = fixture();
    let mut app = editor(dir.path(), Box::new(Host));
    let ctx = egui::Context::default();
    let output = frame(&mut app, &ctx, vec![], false);
    assert!(position(&output, "Frame selection").is_some());
    assert!(position(&output, "Lightmaps").is_none());
    assert!(app.controller.bake_lightmaps(false, false).is_err());
}

#[test]
fn the_keyboard_alone_starts_a_bake() {
    let mut rig = Rig::new(true, found(State::Missing));
    rig.focus("Bake");
    rig.answer(running(Phase::Tracing, 10));
    rig.press(egui::Key::Space);
    assert_eq!(rig.headline(), "Baking: tracing light");
}

#[test]
fn a_narrow_window_still_shows_the_whole_toolbar() {
    let mut rig = Rig::new(true, found(State::Missing));
    rig.app.lightmaps.open = false;
    rig.answer(running(Phase::Tracing, 425));
    rig.app.controller.bake_lightmaps(false, false).unwrap();
    let size = egui::vec2(640.0, 480.0);
    let mut output = frame_of(&mut rig.app, &rig.ctx, size, vec![], false);
    for _ in 0..12 {
        output = frame_of(&mut rig.app, &rig.ctx, size, vec![], false);
    }
    for text in ["Save", "Lightmaps", "Baking: tracing light 42.5%"] {
        let place = position(&output, text).unwrap_or_else(|| panic!("no {text:?}"));
        assert!(place.x < size.x - 20.0, "{text}: {place}");
    }
}

#[test]
fn the_side_panels_scroll_to_their_end_in_a_small_window() {
    let mut rig = Rig::new(true, found(State::Missing));
    rig.app.lightmaps.open = false;
    let mut entity = rig.app.selected().unwrap();
    let revision = |rig: &Rig| rig.app.controller.document().unwrap().revision().to_owned();
    for number in 0..40 {
        entity.id = format!("copy{number}");
        entity.name = format!("Copy {number}");
        let create = EditOperation::CreateEntity {
            entity: entity.clone(),
        };
        let revision = revision(&rig);
        rig.app.controller.apply(create, &revision).unwrap();
    }
    let size = egui::vec2(640.0, 480.0);
    for (text, x) in [("Copy 39", 60.0), ("Apply entity", 560.0)] {
        for _ in 0..60 {
            let wheel = egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -400.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Default::default(),
            };
            let events = vec![egui::Event::PointerMoved(egui::pos2(x, 200.0)), wheel];
            frame_of(&mut rig.app, &rig.ctx, size, events, false);
        }
        let output = frame_of(&mut rig.app, &rig.ctx, size, vec![], false);
        let shown = output.shapes.iter().any(|shape| match &shape.shape {
            egui::epaint::Shape::Text(found) if found.galley.job.text == text => {
                let middle = found.pos + found.galley.size() / 2.0;
                shape.clip_rect.contains(middle) && middle.y < size.y - 90.0
            }
            _ => false,
        });
        assert!(shown, "{text:?} must be on screen");
    }
}

#[test]
fn every_state_on_disk_has_its_own_words() {
    for (marked, state, headline) in [
        (false, State::Missing, "No static objects"),
        (true, State::Missing, "Not baked"),
        (true, State::Fresh, "Up to date"),
        (true, State::Stale, "Out of date"),
        (true, State::Incomplete, "Incomplete"),
        (true, State::Supplied, "Supplied by the author"),
    ] {
        let mut rig = Rig::new(marked, found(state));
        assert_eq!(rig.headline(), headline);
        assert!(rig.shows(headline), "{headline} must be on screen");
        assert!(!display(&rig.app.controller).detail.is_empty());
        // The open window checked once and then left the host alone.
        assert_eq!(rig.actions(), [LightmapAction::Check]);
    }
}

#[test]
fn a_check_shows_that_it_runs_and_a_failure_shows_its_reason() {
    let mut rig = Rig::new(true, running(Phase::Reading, 0));
    assert_eq!(rig.headline(), "Checking");
    rig.answer(failed(
        "lightmap.camera.missing",
        "the scene has no Camera3D. Add one.",
    ));
    rig.settle();
    assert_eq!(rig.headline(), "Failed");
    assert!(rig.shows("the scene has no Camera3D. Add one."));
    assert_eq!(rig.actions().len(), 1, "a failed check is not repeated");
}

#[test]
fn a_bake_shows_progress_and_is_cancelled_without_waiting() {
    let mut rig = Rig::new(true, found(State::Missing));
    rig.answer(running(Phase::Tracing, 425));
    rig.click("Bake");
    let bake = LightmapAction::Bake {
        force: false,
        replace_supplied: false,
    };
    assert_eq!(rig.actions(), [LightmapAction::Check, bake]);
    assert_eq!(rig.headline(), "Baking: tracing light");
    assert!(rig.shows("42.5%"));

    rig.click("Cancel bake");
    assert_eq!(rig.calls.borrow().cancels, 1);
    // The host has not stopped yet, and the window goes on drawing.
    assert_eq!(rig.headline(), "Cancelling");
    rig.click("Cancel bake");
    assert_eq!(rig.calls.borrow().cancels, 1, "the button is off now");

    rig.answer(LightmapStatus::Cancelled);
    rig.frame(vec![], false);
    assert_eq!(rig.headline(), "Not baked");
    assert!(rig.shows("The bake was cancelled. The project is unchanged."));
}

#[test]
fn an_up_to_date_scene_is_baked_again_only_by_force() {
    let mut rig = Rig::new(true, found(State::Fresh));
    rig.click("Bake again");
    let forced = LightmapAction::Bake {
        force: true,
        replace_supplied: false,
    };
    assert_eq!(rig.actions()[1], forced);
}

#[test]
fn removing_a_bake_asks_first() {
    let mut rig = Rig::new(true, found(State::Fresh));
    rig.click("Remove bake...");
    assert_eq!(rig.actions(), [LightmapAction::Check]);
    rig.click("Cancel");
    assert!(!rig.shows("Delete the bake"));
    assert_eq!(rig.actions(), [LightmapAction::Check]);

    rig.click("Remove bake...");
    rig.answer(running(Phase::Reading, 0));
    rig.click("Delete the bake");
    assert_eq!(rig.actions()[1], LightmapAction::Clear);
    assert_eq!(rig.headline(), "Removing the bake");
}

#[test]
fn pressing_twice_does_not_confirm_a_question_about_lightmaps() {
    for (state, button, question) in [
        (State::Fresh, "Remove bake...", Question::Clear),
        (State::Supplied, "Replace and bake...", Question::Replace),
    ] {
        Rig::press_twice(
            button,
            || Rig::new(true, found(state)),
            |rig, how| {
                assert_eq!(rig.actions(), [LightmapAction::Check], "{button} by {how}");
                assert!(
                    rig.app.lightmaps.question == Some(question),
                    "{button} by {how}"
                );
            },
        );
    }
}

#[test]
fn supplied_lightmaps_are_replaced_only_after_a_question() {
    let mut rig = Rig::new(true, found(State::Supplied));
    rig.click("Remove bake...");
    assert!(!rig.shows("Delete the bake"), "there is no bake to remove");
    rig.click("Replace and bake...");
    assert_eq!(rig.actions(), [LightmapAction::Check]);
    rig.click("Replace them");
    let replace = LightmapAction::Bake {
        force: false,
        replace_supplied: true,
    };
    assert_eq!(rig.actions()[1], replace);
}

#[test]
fn nothing_starts_while_playing_or_with_unsaved_edits() {
    let mut rig = Rig::new(true, found(State::Missing));
    rig.app.controller.play().unwrap();
    rig.settle();
    rig.click("Bake");
    assert!(rig.shows(
        "A bake cannot start: stop the game first: a bake changes files that the game reads."
    ));
    rig.app.controller.stop().unwrap();

    let mut entity = rig.app.selected().unwrap();
    entity.name = "Renamed".into();
    rig.app.apply_entity(entity);
    rig.settle();
    rig.click("Bake");
    assert_eq!(rig.headline(), "Not known");
    assert!(
        rig.shows("A bake cannot start: save the scene first: a bake reads the scene from disk.")
    );
    assert_eq!(rig.actions(), [LightmapAction::Check]);

    // A save makes the state known again.
    rig.app.controller.save().unwrap();
    rig.settle();
    assert_eq!(rig.headline(), "Not baked");
    assert_eq!(rig.actions(), [LightmapAction::Check; 2]);
}

#[test]
fn a_lock_held_by_another_program_is_named_and_the_project_can_be_read_again() {
    let mut rig = Rig::new(true, found(State::Missing));
    rig.answer(failed(
        LightmapFailure::BUSY,
        "another lightmap bake is running. Wait until it has ended.",
    ));
    rig.click("Bake");
    rig.wait();
    rig.settle();
    assert_eq!(rig.headline(), "In use by another program");
    assert!(!rig.app.controller.is_document_outdated());

    // The other program publishes, and the author reads the project again.
    let baked = MARKED.replace("\"Object\"", "\"Baked elsewhere\"");
    std::fs::write(rig.dir.path().join("scene.json"), baked).unwrap();
    rig.answer(found(State::Fresh));
    rig.click("Read project again");
    rig.wait();
    rig.settle();
    assert_eq!(rig.app.selected().unwrap().name, "Baked elsewhere");
    assert_eq!(rig.headline(), "Up to date");
}

#[test]
fn a_change_by_another_program_is_not_called_up_to_date() {
    let mut rig = Rig::new(true, running(Phase::Reading, 0));
    let mut entity = rig.app.selected().unwrap();
    entity.name = "Renamed".into();
    rig.app.apply_entity(entity);
    let baked = MARKED.replace("\"Object\"", "\"Baked elsewhere\"");
    std::fs::write(rig.dir.path().join("scene.json"), baked).unwrap();
    rig.answer(found(State::Fresh));
    rig.settle();
    assert_eq!(rig.headline(), "Changed by another program");

    // The unsaved change is dropped only after a question.
    rig.click("Read project again");
    rig.click("Cancel");
    assert_eq!(rig.app.selected().unwrap().name, "Renamed");
    rig.click("Read project again");
    rig.click("Drop my changes");
    assert_eq!(rig.app.selected().unwrap().name, "Baked elsewhere");
    assert_eq!(rig.headline(), "Up to date");
}

#[test]
fn closing_during_a_bake_asks_stops_it_and_waits_without_blocking() {
    let mut rig = Rig::new(true, found(State::Missing));
    rig.answer(running(Phase::Tracing, 10));
    rig.click("Bake");
    let output = rig.frame(vec![], true);
    assert!(sent(&output, &egui::ViewportCommand::CancelClose));
    rig.settle();
    rig.click("Keep baking");
    assert_eq!(rig.app.lightmaps.closing, Closing::No);
    assert_eq!(rig.calls.borrow().cancels, 0);

    rig.frame(vec![], true);
    rig.settle();
    rig.click("Stop and close");
    assert_eq!(rig.calls.borrow().cancels, 1);
    let output = rig.frame(vec![], true);
    assert!(
        sent(&output, &egui::ViewportCommand::CancelClose),
        "the bake has not ended yet"
    );
    rig.answer(LightmapStatus::Cancelled);
    let output = rig.frame(vec![], false);
    assert!(sent(&output, &egui::ViewportCommand::Close));
    let output = rig.frame(vec![], true);
    assert!(!sent(&output, &egui::ViewportCommand::CancelClose));
}

/// The question whether to stop the running bake, with an unsaved graph open.
fn closing_with_an_unsaved_graph() -> Rig {
    let mut rig = Rig::new(true, found(State::Missing));
    let write = |file: &str, text: &str| std::fs::write(rig.dir.path().join(file), text).unwrap();
    write(
        "graph.json",
        r#"{"version":1,"kind":"behavior_tree","nodes":[{"id":"root","node_type":"root","position":[30,40]},{"id":"wait","node_type":"wait","params":{"seconds":1.0},"position":[250,40]}],"edges":[{"from":{"node":"root","port":"child"},"to":{"node":"wait","port":"parent"}}]}"#,
    );
    write(
        "project.json",
        r#"{"schema":1,"name":"Editor","startup_scene":"scene.json","assets":[{"id":"brain","kind":"graph","path":"graph.json"}]}"#,
    );
    rig.app.controller.reload(false).unwrap();
    rig.app.open_graph("brain").unwrap();
    rig.app.graph_view = false;
    let moved = r#"{"op":"set_position","node":"wait","position":[300,80]}"#;
    let session = &mut rig.app.graph.as_mut().unwrap().session;
    session
        .apply(&[serde_json::from_str(moved).unwrap()])
        .unwrap();
    rig.settle();
    rig.answer(running(Phase::Tracing, 10));
    rig.click("Bake");
    rig.frame(vec![], true);
    rig.settle();
    // The bake ends at once when it is told to stop.
    rig.calls.borrow_mut().stops = true;
    rig
}

#[test]
fn pressing_twice_to_stop_a_bake_does_not_answer_about_unsaved_changes() {
    Rig::press_twice(
        "Stop and close",
        closing_with_an_unsaved_graph,
        |rig, how| {
            assert_eq!(rig.calls.borrow().cancels, 1, "by {how}");
            assert!(rig.app.graph_is_dirty(), "by {how}");
            assert!(rig.app.confirm_close, "by {how}");
            assert!(!rig.app.close_approved, "by {how}");
        },
    );
}

#[test]
fn a_stopped_bake_closes_the_window_although_another_program_used_the_lightmaps() {
    let mut rig = Rig::new(true, found(State::Missing));
    rig.answer(failed(LightmapFailure::BUSY, "another bake is running."));
    rig.click("Bake");
    rig.wait();
    rig.settle();
    rig.answer(running(Phase::Tracing, 10));
    rig.click("Bake");
    rig.frame(vec![], true);
    rig.settle();
    rig.click("Stop and close");
    rig.answer(LightmapStatus::Cancelled);
    let start = std::time::Instant::now();
    while !sent(&rig.frame(vec![], false), &egui::ViewportCommand::Close) {
        assert!(start.elapsed().as_secs() < 30, "the window must close");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(rig.app.controller.lightmap_failure().is_none());
}

#[test]
fn the_question_about_closing_goes_when_the_bake_has_ended() {
    let mut rig = Rig::new(true, found(State::Missing));
    rig.answer(running(Phase::Finishing, 990));
    rig.click("Bake");
    rig.frame(vec![], true);
    assert_eq!(rig.app.lightmaps.closing, Closing::Asked);
    rig.answer(LightmapStatus::Finished(LightmapReport {
        state: Some(State::Fresh),
        changed: true,
        notes: vec!["A remark.".into()],
    }));
    let output = rig.frame(vec![], false);
    assert_eq!(rig.app.lightmaps.closing, Closing::No);
    assert!(!sent(&output, &egui::ViewportCommand::Close));
    rig.wait();
    rig.settle();
    assert_eq!(rig.headline(), "Up to date");
    assert!(rig.shows("A remark."));
}

#[test]
fn a_preview_of_a_baked_scene_uses_the_lighting_of_its_camera() {
    let scene = |binding: &str| -> engine_project::Scene {
        serde_json::from_str(&format!(
            r#"{{"schema":1,"scene_id":"scene","entities":[
            {{"id":"a","name":"a","components":{{"Camera3D":{{"active":false,"lighting":{{"indirect":"old"}}}}}}}},
            {{"id":"b","name":"b","components":{{"Camera3D":{{"lighting":{{"indirect":"gi","exposure":0.25}}}}}}}},
            {{"id":"floor","name":"floor","components":{{{binding}}}}}]}}"#
        ))
        .unwrap()
    };
    let camera = preview_camera(&scene(r#""MeshLightmap":{"lightmap":0,"scale":[0.5,1.0]}"#));
    assert_eq!(camera.lighting.indirect.as_deref(), Some("gi"));
    assert_eq!(camera.lighting.exposure, 0.25);
    // Every other scene keeps the neutral preview.
    assert_eq!(preview_camera(&scene("")), Camera3D::default());
}
