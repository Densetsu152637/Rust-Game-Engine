use super::super::lightmap::tests::{MARKED, Rig, found};
use super::*;
use crate::LightmapState;

/// The editor with an unsaved change, after another program has written the scene file.
fn changed_elsewhere() -> Rig {
    let mut rig = Rig::new(true, found(LightmapState::Missing));
    let mut entity = rig.app.selected().unwrap();
    entity.name = "Renamed".into();
    rig.app.apply_entity(entity);
    let scene = MARKED.replace("\"Object\"", "\"Written elsewhere\"");
    std::fs::write(rig.dir.path().join("scene.json"), scene).unwrap();
    rig.settle();
    rig
}

fn on_disk(rig: &Rig) -> String {
    std::fs::read_to_string(rig.dir.path().join("scene.json")).unwrap()
}

#[test]
fn a_refused_save_asks_which_version_stays_and_confirms_the_version_on_disk() {
    let mut rig = changed_elsewhere();
    rig.click("Save");
    assert!(rig.shows("Keep my version..."));
    assert!(rig.app.error.contains("scene.json"), "{}", rig.app.error);
    rig.click("Use the version on disk...");
    assert_eq!(rig.app.selected().unwrap().name, "Renamed", "only asked");
    rig.click("Drop my changes");
    assert_eq!(rig.app.selected().unwrap().name, "Written elsewhere");
    assert!(!rig.app.controller.is_dirty());
    assert!(rig.app.disk_question.is_none());
    assert!(on_disk(&rig).contains("Written elsewhere"));
}

#[test]
fn a_refused_save_overwrites_only_after_a_confirmation() {
    let mut rig = changed_elsewhere();
    rig.click("Save");
    rig.click("Keep my version...");
    assert!(on_disk(&rig).contains("Written elsewhere"), "only asked");
    rig.click("Cancel");
    assert!(on_disk(&rig).contains("Written elsewhere"));
    rig.click("Save");
    rig.click("Keep my version...");
    rig.click("Overwrite");
    assert!(on_disk(&rig).contains("Renamed"));
    assert!(!rig.app.controller.is_dirty());
}

#[test]
fn a_save_on_close_asks_instead_of_overwriting() {
    let mut rig = changed_elsewhere();
    rig.app.confirm_close = true;
    rig.settle();
    rig.click("Save and close");
    assert!(on_disk(&rig).contains("Written elsewhere"));
    assert!(rig.shows("Keep my version..."));
    assert!(!rig.app.confirm_close && !rig.app.close_approved);
}

/// Another program writes the scene file once more.
fn write_again(rig: &Rig) {
    let scene = MARKED.replace("\"Object\"", "\"Written later\"");
    std::fs::write(rig.dir.path().join("scene.json"), scene).unwrap();
}

#[test]
fn a_change_after_the_refusal_is_asked_about_again() {
    let mut rig = changed_elsewhere();
    rig.click("Save");
    write_again(&rig);
    rig.click("Keep my version...");
    rig.click("Overwrite");
    assert!(on_disk(&rig).contains("Written later"));
    assert!(rig.shows("Keep my version..."), "asked again");
    rig.click("Keep my version...");
    rig.click("Overwrite");
    assert!(on_disk(&rig).contains("Renamed"));
}

#[test]
fn a_scene_change_after_a_refusal_for_the_manifest_is_named() {
    let mut rig = Rig::new(true, found(LightmapState::Missing));
    let manifest = rig.dir.path().join("project.json");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, format!("{text}\n")).unwrap();
    rig.click("Save");
    let asked = |file: &str| Some(Question::Choose(file.into()));
    assert_eq!(rig.app.disk_question, asked("project.json"));
    write_again(&rig);
    rig.click("Keep my version...");
    rig.click("Overwrite");
    assert!(on_disk(&rig).contains("Written later"));
    assert_eq!(rig.app.disk_question, asked("scene.json"));
}

#[test]
fn reading_the_project_again_ends_the_question() {
    let mut rig = Rig::new(true, found(LightmapState::Missing));
    write_again(&rig);
    rig.click("Save");
    assert!(rig.app.disk_question.is_some());
    rig.app.controller.read_project_again().unwrap();
    rig.settle();
    assert_eq!(rig.app.selected().unwrap().name, "Written later");
    assert!(rig.app.disk_question.is_none());
}

#[test]
fn a_question_leaves_the_toolbar_free_and_its_confirmation_takes_its_place() {
    for lightmaps_open in [true, false] {
        let mut rig = changed_elsewhere();
        rig.app.lightmaps.open = lightmaps_open;
        // Until a closed window has faded out, egui places others around it.
        for _ in 0..8 {
            rig.settle();
        }
        rig.click("Save");
        let toolbar = rig.place("View settings");
        let question = rig.place("Changed by another program");
        assert!(question.y > toolbar.y + 20.0, "{question} {toolbar}");

        rig.click("Keep my version...");
        let confirmation = rig.place("Overwrite the scene file?");
        assert!(
            confirmation.distance(question) < 40.0,
            "{question} {confirmation}"
        );
    }
}
