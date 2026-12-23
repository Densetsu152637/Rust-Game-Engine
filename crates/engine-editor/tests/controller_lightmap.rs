//! Lightmap tasks of the controller with a host that is told what to answer.

use engine_core::Result;
use engine_editor::{
    EditorController, EditorError, LightmapAction, LightmapActivity, LightmapFailure,
    LightmapPhase, LightmapProgress, LightmapQuality, LightmapReport, LightmapRequest,
    LightmapState, LightmapStatus, PlayHost, PlayStatus,
};
use engine_project::{EditOperation, Project};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

struct Baker {
    requests: Vec<LightmapRequest>,
    status: LightmapStatus,
}

struct Host(Rc<RefCell<Baker>>);

impl PlayHost for Host {
    fn start(&mut self, _: Project) -> Result<()> {
        Ok(())
    }
    fn reload(&mut self, _: Project) -> Result<()> {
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
        Ok(())
    }
}

/// A host from before the lightmap methods.
struct PlainHost;

impl PlayHost for PlainHost {
    fn start(&mut self, _: Project) -> Result<()> {
        Ok(())
    }
    fn reload(&mut self, _: Project) -> Result<()> {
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
}

const SCENE: &str = r#"{"schema":1,"scene_id":"scene","entities":[
    {"id":"lamp","name":"Lamp","components":{"Transform":{"position":[0,0,0]}}},
    {"id":"floor","name":"Floor","components":{"Transform":{"position":[0,0,0]},"MeshRenderer":{"mesh":"floor"},"LightmapStatic":{}}}]}"#;

const RUNNING: LightmapStatus = LightmapStatus::Running(LightmapProgress {
    phase: LightmapPhase::Tracing,
    permille: 500,
});

const BAKED: &str = r#""LightmapStatic":{},"MeshLightmap":{"lightmap":1,"scale":[0.5,1.0]}"#;

fn project() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("scene.json"), SCENE).unwrap();
    fs::write(
        directory.path().join("project.json"),
        r#"{"schema":1,"name":"Editor","startup_scene":"scene.json","assets":[{"id":"floor","path":"floor.mesh","kind":"mesh"}]}"#,
    )
    .unwrap();
    fs::write(
        directory.path().join("floor.mesh"),
        "CGMESH 1\nvertex 0 0 0 0 0\nvertex 1 0 0 1 0\nvertex 0 1 0 0 1\n",
    )
    .unwrap();
    directory
}

fn open(project: &Path) -> (EditorController, Rc<RefCell<Baker>>) {
    let baker = Rc::new(RefCell::new(Baker {
        requests: Vec::new(),
        status: RUNNING,
    }));
    let mut controller = EditorController::new(Box::new(Host(Rc::clone(&baker))));
    controller
        .open(project.join("project.json"), false)
        .unwrap();
    (controller, baker)
}

fn move_lamp(controller: &mut EditorController, x: f32) -> Result<()> {
    let revision = controller.document().unwrap().revision().to_owned();
    let operation = EditOperation::SetPosition {
        entity_id: "lamp".into(),
        position: [x, 0.0, 0.0],
    };
    controller.apply(operation, &revision)
}

fn finished(state: Option<LightmapState>, changed: bool) -> LightmapStatus {
    LightmapStatus::Finished(LightmapReport {
        state,
        changed,
        notes: Vec::new(),
    })
}

fn failed(code: &str) -> LightmapStatus {
    LightmapStatus::Failed(LightmapFailure {
        code: code.into(),
        message: "The bake went wrong.".into(),
    })
}

/// Polls until nothing is written or read any more. Returns whether the project was read again.
fn settle(controller: &mut EditorController) -> bool {
    let start = Instant::now();
    let mut read = false;
    loop {
        read |= controller.poll_lightmaps();
        // A check compares the scene with its file on another thread, which does not count as busy.
        if controller.lightmap_activity() == LightmapActivity::Idle {
            return read;
        }
        assert!(start.elapsed().as_secs() < 30, "the task must end");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn is_lightmap_error(result: Result<()>) -> bool {
    result.is_err_and(|error| {
        matches!(
            error.downcast_ref::<EditorError>(),
            Some(EditorError::Lightmap(_))
        )
    })
}

/// Binds the floor to a lightmap in the scene file, as a bake by another program does.
fn bake_elsewhere(project: &Path) {
    let path = project.join("scene.json");
    let mut scene: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    scene["entities"][1]["components"]["MeshLightmap"] =
        serde_json::json!({"lightmap": 1, "scale": [0.5, 1.0]});
    fs::write(path, scene.to_string()).unwrap();
}

/// The editor after a bake that was refused because another program bakes. That one still runs, so
/// the project that was read again after the failure has no bindings yet.
fn open_while_another_program_bakes(project: &Path) -> (EditorController, Rc<RefCell<Baker>>) {
    let (mut controller, baker) = open(project);
    controller.bake_lightmaps(false, false).unwrap();
    baker.borrow_mut().status = failed(LightmapFailure::BUSY);
    assert!(settle(&mut controller));
    assert!(controller.lightmap_failure().unwrap().is_busy());
    assert!(!controller.is_document_outdated());
    (controller, baker)
}

fn changed_file(result: Result<()>) -> PathBuf {
    match result.unwrap_err().downcast_ref::<EditorError>() {
        Some(EditorError::ChangedOnDisk { file }) => file.clone(),
        other => panic!("{other:?}"),
    }
}

/// A save must write nothing and name `file`. This is what protects the other program's work,
/// whatever the Lightmaps window knows.
fn assert_a_save_is_refused(controller: &mut EditorController, project: &Path, file: &str) {
    let files = || ["scene.json", "project.json"].map(|name| fs::read(project.join(name)).unwrap());
    let before = files();
    assert_eq!(changed_file(controller.save()), Path::new(file));
    assert_eq!(files(), before);
}

/// Edits and saves the open scene, which must have the binding of the other program by now.
fn assert_a_save_keeps_the_binding(controller: &mut EditorController, project: &Path) {
    move_lamp(controller, 3.0).unwrap();
    controller.save().unwrap();
    assert_eq!(binding(project)["lightmap"], 1);
}

/// The binding of the floor in the scene file.
fn binding(project: &Path) -> serde_json::Value {
    let bytes = fs::read(project.join("scene.json")).unwrap();
    let scene: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    scene["entities"][1]["components"]["MeshLightmap"].clone()
}

#[test]
fn a_bake_gets_the_saved_scene_and_the_quality() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    controller.set_lightmap_quality(LightmapQuality::Draft);
    controller.bake_lightmaps(true, false).unwrap();
    let request = baker.borrow().requests[0].clone();
    let document = controller.document().unwrap();
    assert_eq!(request.manifest, document.project().manifest);
    assert_eq!(request.scene, PathBuf::from("scene.json"));
    assert_eq!(request.quality, LightmapQuality::Draft);
    let expected = LightmapAction::Bake {
        force: true,
        replace_supplied: false,
    };
    assert_eq!(request.action, expected);

    assert!(!controller.poll_lightmaps());
    let running = LightmapActivity::Baking {
        progress: LightmapProgress {
            phase: LightmapPhase::Tracing,
            permille: 500,
        },
        cancelling: false,
    };
    assert_eq!(controller.lightmap_activity(), running);
}

#[test]
fn a_bake_is_refused_while_playing_and_with_unsaved_edits() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    controller.play().unwrap();
    assert!(is_lightmap_error(controller.bake_lightmaps(false, false)));
    assert!(controller.status().contains("stop the game"));
    assert!(is_lightmap_error(controller.clear_lightmaps()));
    controller.stop().unwrap();

    move_lamp(&mut controller, 1.0).unwrap();
    assert!(is_lightmap_error(controller.bake_lightmaps(false, false)));
    assert!(controller.status().contains("save the scene"));
    assert!(is_lightmap_error(controller.clear_lightmaps()));
    assert!(is_lightmap_error(controller.read_project_again()));
    assert!(baker.borrow().requests.is_empty());

    controller.save().unwrap();
    controller.bake_lightmaps(false, false).unwrap();
}

#[test]
fn the_scene_cannot_change_during_a_bake_and_the_next_save_keeps_the_new_bindings() {
    let project = project();
    let scene = project.path().join("scene.json");
    let (mut controller, baker) = open(project.path());
    move_lamp(&mut controller, 1.0).unwrap();
    controller.save().unwrap();
    controller
        .select_many(vec!["lamp".into(), "floor".into()])
        .unwrap();
    controller.bake_lightmaps(false, false).unwrap();

    // The host publishes: from here on the open document is older than the file.
    let mut written = fs::read_to_string(&scene).unwrap();
    let document: serde_json::Value = serde_json::from_str(&written).unwrap();
    written = document.to_string();
    let marked = document["entities"][1]["components"]["LightmapStatic"].to_string();
    let marked = format!("\"LightmapStatic\":{marked}");
    assert!(written.contains(&marked));
    let baked = format!("{marked},{}", &BAKED["\"LightmapStatic\":{},".len()..]);
    fs::write(&scene, written.replace(&marked, &baked)).unwrap();

    assert!(is_lightmap_error(move_lamp(&mut controller, 2.0)));
    assert!(is_lightmap_error(controller.save()));
    assert!(is_lightmap_error(controller.undo()));
    assert!(is_lightmap_error(controller.redo()));
    assert!(is_lightmap_error(controller.play()));
    assert!(is_lightmap_error(controller.reload(true)));
    assert!(is_lightmap_error(controller.close(true)));

    baker.borrow_mut().status = finished(Some(LightmapState::Fresh), true);
    let _ = controller.poll_lightmaps();
    assert_eq!(controller.lightmap_activity(), LightmapActivity::Reading);
    assert!(is_lightmap_error(controller.save()), "not read again yet");
    assert!(settle(&mut controller));

    assert_eq!(controller.lightmap_state(), Some(LightmapState::Fresh));
    assert_eq!(controller.selection(), ["lamp", "floor"]);
    assert!(!controller.is_dirty());
    let notice = controller.lightmap_notice().unwrap();
    assert!(notice.contains("undo history was cleared"), "{notice}");
    assert!(controller.undo().is_err(), "an old scene has no bindings");
    move_lamp(&mut controller, 3.0).unwrap();
    controller.save().unwrap();
    assert_eq!(binding(project.path())["lightmap"], 1);
}

#[test]
fn a_bake_that_leaves_the_scene_as_it_is_keeps_the_undo_history() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    move_lamp(&mut controller, 1.0).unwrap();
    controller.save().unwrap();
    controller.bake_lightmaps(false, false).unwrap();
    baker.borrow_mut().status = finished(Some(LightmapState::Fresh), true);
    assert!(settle(&mut controller), "the maps may differ");
    let notice = controller.lightmap_notice().unwrap();
    assert_eq!(notice, "The lightmaps were baked.");
    controller.undo().unwrap();
    assert!(controller.is_dirty());
    assert_eq!(controller.lightmap_state(), None, "the scene changed");
    controller.redo().unwrap();
    assert_eq!(controller.lightmap_state(), Some(LightmapState::Fresh));
}

#[test]
fn a_project_that_cannot_be_read_again_is_protected_until_it_can() {
    let project = project();
    let scene = project.path().join("scene.json");
    let (mut controller, baker) = open(project.path());
    controller.bake_lightmaps(false, false).unwrap();
    fs::write(&scene, "damaged").unwrap();
    baker.borrow_mut().status = failed("lightmap.restore");
    settle(&mut controller);

    assert!(controller.is_document_outdated());
    let failure = controller.lightmap_failure().unwrap().message.clone();
    assert!(failure.starts_with("The bake went wrong."), "{failure}");
    assert!(failure.contains("Read project again"), "{failure}");
    assert!(is_lightmap_error(controller.save()));
    assert!(is_lightmap_error(move_lamp(&mut controller, 1.0)));
    assert!(is_lightmap_error(controller.bake_lightmaps(false, false)));
    assert_eq!(fs::read_to_string(&scene).unwrap(), "damaged");

    fs::write(&scene, SCENE.replace("\"LightmapStatic\":{}", BAKED)).unwrap();
    controller.read_project_again().unwrap();
    assert!(settle(&mut controller));
    assert!(controller.lightmap_failure().is_none());
    controller.save().unwrap();
    assert_eq!(binding(project.path())["lightmap"], 1);
}

#[test]
fn a_bake_that_finds_the_work_of_another_program_reads_the_project_again() {
    let project = project();
    let (mut controller, baker) = open_while_another_program_bakes(project.path());
    bake_elsewhere(project.path());
    controller.bake_lightmaps(false, false).unwrap();
    baker.borrow_mut().status = finished(Some(LightmapState::Fresh), false);
    assert!(settle(&mut controller));

    assert_eq!(controller.lightmap_state(), Some(LightmapState::Fresh));
    assert!(controller.lightmap_failure().is_none());
    let notice = controller.lightmap_notice().unwrap();
    assert!(notice.contains("already up to date"), "{notice}");
    assert!(notice.contains("undo history was cleared"), "{notice}");
    assert_a_save_keeps_the_binding(&mut controller, project.path());
}

#[test]
fn a_check_after_a_busy_failure_shows_the_state_and_later_the_work_of_the_other_program() {
    let project = project();
    let (mut controller, baker) = open_while_another_program_bakes(project.path());
    assert!(!controller.needs_lightmap_check(), "not again and again");

    // The other program has not written yet, and a check does not see that it still runs.
    controller.check_lightmaps().unwrap();
    baker.borrow_mut().status = finished(Some(LightmapState::Missing), false);
    assert!(!settle(&mut controller));
    assert_eq!(controller.lightmap_state(), Some(LightmapState::Missing));
    assert!(controller.lightmap_failure().is_none());

    bake_elsewhere(project.path());
    assert_a_save_is_refused(&mut controller, project.path(), "scene.json");
    controller.check_lightmaps().unwrap();
    baker.borrow_mut().status = finished(Some(LightmapState::Fresh), false);
    assert!(settle(&mut controller));
    assert_a_save_keeps_the_binding(&mut controller, project.path());
}

#[test]
fn unsaved_edits_after_a_busy_failure_cannot_undo_the_other_bake() {
    let project = project();
    let (mut controller, _baker) = open_while_another_program_bakes(project.path());
    move_lamp(&mut controller, 1.0).unwrap();
    bake_elsewhere(project.path());
    assert_a_save_is_refused(&mut controller, project.path(), "scene.json");
    assert!(is_lightmap_error(controller.read_project_again()));
    controller.undo().unwrap();
    controller.read_project_again().unwrap();
    assert!(settle(&mut controller));
    assert_a_save_keeps_the_binding(&mut controller, project.path());
}

#[test]
fn a_save_without_any_check_does_not_undo_a_bake_by_another_program() {
    for edited in [false, true] {
        let project = project();
        let (mut controller, _baker) = open(project.path());
        if edited {
            move_lamp(&mut controller, 1.0).unwrap();
        }
        bake_elsewhere(project.path());
        assert_a_save_is_refused(&mut controller, project.path(), "scene.json");
        assert_a_save_is_refused(&mut controller, project.path(), "scene.json");
        assert_eq!(controller.is_dirty(), edited, "the edit is still there");

        // First answer: the version on disk.
        controller.reload(true).unwrap();
        assert_a_save_keeps_the_binding(&mut controller, project.path());
    }
}

#[test]
fn a_save_over_the_changes_keeps_the_version_of_the_editor() {
    let project = project();
    let (mut controller, _baker) = open(project.path());
    move_lamp(&mut controller, 1.0).unwrap();
    bake_elsewhere(project.path());
    assert_a_save_is_refused(&mut controller, project.path(), "scene.json");
    controller.save_over_changes().unwrap();
    assert!(!controller.is_dirty());
    assert!(binding(project.path()).is_null());
    // The file is the editor's again.
    move_lamp(&mut controller, 2.0).unwrap();
    controller.save().unwrap();
    controller.save().unwrap();
}

#[test]
fn a_save_is_refused_when_another_program_changed_only_the_manifest() {
    let project = project();
    let (mut controller, _baker) = open(project.path());
    move_lamp(&mut controller, 1.0).unwrap();
    let mesh = project.path().join("floor.mesh");
    fs::copy(&mesh, project.path().join("copy.mesh")).unwrap();
    let manifest = project.path().join("project.json");
    let text = fs::read_to_string(&manifest).unwrap();
    let copy = r#"{"id":"copy","path":"copy.mesh","kind":"mesh"},{"id":"floor""#;
    fs::write(&manifest, text.replace(r#"{"id":"floor""#, copy)).unwrap();
    assert_a_save_is_refused(&mut controller, project.path(), "project.json");

    controller.save_over_changes().unwrap();
    let assets = &controller.document().unwrap().project().assets;
    assert!(assets.contains_key("copy"), "the new manifest is in use");
    controller.undo().unwrap();
    controller.save().unwrap();
}

#[test]
fn a_change_after_a_check_is_caught_by_the_save() {
    // The host may also have failed to find the state.
    for end in [
        finished(Some(LightmapState::Fresh), false),
        failed("lightmap.uv2.missing"),
    ] {
        for edited in [false, true] {
            let project = project();
            let (mut controller, baker) = open(project.path());
            controller.check_lightmaps().unwrap();
            baker.borrow_mut().status = end.clone();
            assert!(!settle(&mut controller));
            if edited {
                move_lamp(&mut controller, 1.0).unwrap();
            }
            bake_elsewhere(project.path());
            assert_a_save_is_refused(&mut controller, project.path(), "scene.json");
        }
    }
}

#[test]
fn a_failed_check_takes_over_a_bake_by_another_program_and_then_shows_the_failure() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    bake_elsewhere(project.path());
    controller.check_lightmaps().unwrap();
    baker.borrow_mut().status = failed("lightmap.uv2.missing");
    assert!(settle(&mut controller));
    let notice = controller.lightmap_notice().unwrap();
    assert!(notice.contains("Another program"), "{notice}");
    assert!(controller.lightmap_failure().is_none());

    // The failure is shown for the scene that is open now.
    assert!(controller.needs_lightmap_check());
    controller.check_lightmaps().unwrap();
    assert!(!settle(&mut controller));
    let failure = controller.lightmap_failure().unwrap();
    assert_eq!(failure.code, "lightmap.uv2.missing");
    assert!(!controller.needs_lightmap_check(), "not again and again");
    assert_a_save_keeps_the_binding(&mut controller, project.path());
}

#[test]
fn a_file_in_another_format_is_read_again_only_once() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    let scene = project.path().join("scene.json");
    let value: serde_json::Value = serde_json::from_str(SCENE).unwrap();
    fs::write(&scene, value.to_string()).unwrap();
    baker.borrow_mut().status = finished(Some(LightmapState::Fresh), false);
    controller.check_lightmaps().unwrap();
    assert!(settle(&mut controller));
    controller.check_lightmaps().unwrap();
    assert!(!settle(&mut controller), "the new format is known");
    assert_eq!(controller.lightmap_state(), Some(LightmapState::Fresh));
    controller.save().unwrap();
}

#[test]
fn a_check_takes_over_a_bake_that_was_never_seen_running() {
    // Stale: the other program baked with another quality.
    for state in [LightmapState::Fresh, LightmapState::Stale] {
        let project = project();
        let (mut controller, baker) = open(project.path());
        bake_elsewhere(project.path());
        controller.check_lightmaps().unwrap();
        baker.borrow_mut().status = finished(Some(state), false);
        assert!(settle(&mut controller));
        let notice = controller.lightmap_notice().unwrap();
        assert!(notice.contains("Another program"), "{notice}");
        assert!(notice.contains("undo history was cleared"), "{notice}");
        assert!(!controller.is_document_outdated());

        // The report can be older than the file, so the state is checked once more.
        assert_eq!(controller.lightmap_state(), None);
        assert!(controller.needs_lightmap_check());
        controller.check_lightmaps().unwrap();
        assert!(!settle(&mut controller), "nothing changed since");
        assert_eq!(controller.lightmap_state(), Some(state));
        assert!(!controller.needs_lightmap_check());
        assert_a_save_keeps_the_binding(&mut controller, project.path());
    }
}

#[test]
fn a_check_warns_when_the_edited_scene_is_older_than_its_file() {
    for end in [
        finished(Some(LightmapState::Fresh), false),
        failed("lightmap.uv2.missing"),
    ] {
        let project = project();
        let (mut controller, baker) = open(project.path());
        controller.check_lightmaps().unwrap();
        move_lamp(&mut controller, 1.0).unwrap();
        bake_elsewhere(project.path());
        baker.borrow_mut().status = end;
        assert!(!settle(&mut controller));
        assert!(controller.is_dirty(), "the edit is still there");
        assert!(controller.lightmap_failure().unwrap().is_changed());
        assert_a_save_is_refused(&mut controller, project.path(), "scene.json");
        assert!(controller.lightmap_failure().unwrap().is_changed());

        controller.save_over_changes().unwrap();
        assert!(controller.lightmap_failure().is_none(), "dealt with");
        assert!(controller.needs_lightmap_check());
    }
}

#[test]
fn a_check_says_that_a_deleted_scene_file_must_be_put_back() {
    let project = project();
    let scene = project.path().join("scene.json");
    let (mut controller, baker) = open(project.path());
    controller.check_lightmaps().unwrap();
    move_lamp(&mut controller, 1.0).unwrap();
    fs::remove_file(&scene).unwrap();
    baker.borrow_mut().status = failed("lightmap.scene");
    assert!(!settle(&mut controller));
    let message = &controller.lightmap_failure().unwrap().message;
    assert!(message.contains("scene.json is missing"), "{message}");
    assert!(!message.contains("which version"), "{message}");
    assert!(controller.save().is_err());
    assert!(!scene.exists());

    fs::write(&scene, SCENE).unwrap();
    controller.save().unwrap();
    assert!(controller.lightmap_failure().is_none());
}

#[test]
fn a_check_does_not_replace_the_scene_of_a_running_game() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    controller.check_lightmaps().unwrap();
    controller.play().unwrap();
    bake_elsewhere(project.path());
    baker.borrow_mut().status = finished(Some(LightmapState::Fresh), false);
    assert!(!settle(&mut controller));
    assert!(controller.lightmap_failure().unwrap().is_changed());
    assert_eq!(controller.lightmap_state(), None);

    controller.stop().unwrap();
    controller.check_lightmaps().unwrap();
    assert!(settle(&mut controller));
    assert!(controller.lightmap_failure().is_none());
    assert_a_save_keeps_the_binding(&mut controller, project.path());
}

#[test]
fn a_save_during_a_check_is_not_taken_for_another_program() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    controller.check_lightmaps().unwrap();
    move_lamp(&mut controller, 1.0).unwrap();
    controller.save().unwrap();
    baker.borrow_mut().status = finished(Some(LightmapState::Stale), false);
    assert!(!settle(&mut controller));
    assert!(controller.lightmap_failure().is_none());
    assert_eq!(controller.lightmap_state(), None);
    assert!(controller.needs_lightmap_check());
    controller.undo().unwrap();
}

#[test]
fn a_check_protects_a_project_that_cannot_be_read() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    controller.check_lightmaps().unwrap();
    fs::write(project.path().join("scene.json"), "damaged").unwrap();
    baker.borrow_mut().status = finished(Some(LightmapState::Fresh), false);
    assert!(!settle(&mut controller));
    assert!(controller.is_document_outdated());
    assert_eq!(controller.lightmap_state(), None);
    assert!(is_lightmap_error(controller.save()));
}

#[test]
fn a_cancelled_bake_reads_what_another_program_wrote() {
    let project = project();
    let (mut controller, baker) = open_while_another_program_bakes(project.path());
    bake_elsewhere(project.path());
    controller.bake_lightmaps(false, false).unwrap();
    controller.cancel_lightmaps().unwrap();
    baker.borrow_mut().status = LightmapStatus::Cancelled;
    assert!(settle(&mut controller));
    assert!(controller.lightmap_failure().is_none());
    assert!(controller.needs_lightmap_check());
    assert_a_save_keeps_the_binding(&mut controller, project.path());
}

#[test]
fn a_failure_without_changes_keeps_the_document_and_is_not_checked_away() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    move_lamp(&mut controller, 1.0).unwrap();
    controller.save().unwrap();
    controller.bake_lightmaps(false, false).unwrap();
    baker.borrow_mut().status = failed("lightmap.uv2.missing");
    settle(&mut controller);
    assert_eq!(
        controller.lightmap_failure().unwrap().code,
        "lightmap.uv2.missing"
    );
    assert!(controller.status().contains("The bake went wrong."));
    assert!(!controller.needs_lightmap_check());
    controller.undo().unwrap();
}

#[test]
fn a_cancelled_bake_keeps_the_known_state_and_a_late_cancel_says_so() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    assert!(is_lightmap_error(controller.cancel_lightmaps()));
    controller.check_lightmaps().unwrap();
    baker.borrow_mut().status = finished(Some(LightmapState::Stale), false);
    settle(&mut controller);
    let _ = controller.poll_lightmaps();
    assert_eq!(controller.lightmap_state(), Some(LightmapState::Stale));

    for (end, state, words) in [
        (
            LightmapStatus::Cancelled,
            LightmapState::Stale,
            "The project is unchanged",
        ),
        (
            finished(Some(LightmapState::Fresh), true),
            LightmapState::Fresh,
            "already writing its files",
        ),
    ] {
        baker.borrow_mut().status = RUNNING;
        controller.bake_lightmaps(false, false).unwrap();
        controller.cancel_lightmaps().unwrap();
        let _ = controller.poll_lightmaps();
        assert!(matches!(
            controller.lightmap_activity(),
            LightmapActivity::Baking {
                cancelling: true,
                ..
            }
        ));
        baker.borrow_mut().status = end;
        settle(&mut controller);
        assert_eq!(controller.lightmap_state(), Some(state));
        assert!(controller.lightmap_notice().unwrap().contains(words));
    }
}

#[test]
fn the_state_belongs_to_one_scene_and_quality() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    assert!(controller.needs_lightmap_check());
    controller.check_lightmaps().unwrap();
    assert!(!controller.needs_lightmap_check(), "one is running");
    assert!(is_lightmap_error(controller.bake_lightmaps(false, false)));
    // A check does not write, so it does not stop the author.
    move_lamp(&mut controller, 1.0).unwrap();
    baker.borrow_mut().status = finished(Some(LightmapState::Fresh), false);
    assert!(!settle(&mut controller));
    assert_eq!(controller.lightmap_state(), None, "for the former scene");
    controller.undo().unwrap();
    assert_eq!(controller.lightmap_state(), Some(LightmapState::Fresh));
    controller.set_lightmap_quality(LightmapQuality::Draft);
    assert_eq!(controller.lightmap_state(), None);
    assert!(controller.needs_lightmap_check());
}

#[test]
fn a_check_of_a_former_project_does_not_reach_the_next_one() {
    let (first, second) = (project(), project());
    for end in [
        finished(Some(LightmapState::Fresh), false),
        failed("lightmap.record"),
    ] {
        let (mut controller, baker) = open(first.path());
        controller.check_lightmaps().unwrap();
        controller
            .open(second.path().join("project.json"), false)
            .unwrap();
        baker.borrow_mut().status = end;
        assert!(!controller.poll_lightmaps());
        assert_eq!(controller.lightmap_state(), None);
        assert!(controller.lightmap_failure().is_none());
        assert!(controller.needs_lightmap_check());
    }
}

#[test]
fn a_clear_keeps_its_remarks_and_asks_for_a_new_check() {
    let project = project();
    let (mut controller, baker) = open(project.path());
    controller.clear_lightmaps().unwrap();
    assert_eq!(controller.lightmap_activity(), LightmapActivity::Clearing);
    baker.borrow_mut().status = LightmapStatus::Finished(LightmapReport {
        state: None,
        changed: true,
        notes: vec!["One file is left.".into()],
    });
    settle(&mut controller);
    let notice = controller.lightmap_notice().unwrap();
    assert_eq!(notice, "The lightmap bake was removed. One file is left.");
    assert!(controller.needs_lightmap_check());
}

#[test]
fn a_host_without_a_baker_refuses_every_task() {
    let project = project();
    let mut controller = EditorController::new(Box::new(PlainHost));
    controller
        .open(project.path().join("project.json"), false)
        .unwrap();
    assert!(!controller.offers_lightmaps());
    assert!(!controller.needs_lightmap_check());
    assert!(is_lightmap_error(controller.check_lightmaps()));
    assert!(is_lightmap_error(controller.bake_lightmaps(false, false)));
    let mut host = PlainHost;
    assert_eq!(host.poll_lightmaps().unwrap(), LightmapStatus::Idle);
    assert!(is_lightmap_error(host.cancel_lightmaps()));
    let request = LightmapRequest {
        manifest: "project.json".into(),
        scene: "scene.json".into(),
        quality: LightmapQuality::Final,
        action: LightmapAction::Check,
    };
    assert!(is_lightmap_error(host.start_lightmaps(request)));
}
