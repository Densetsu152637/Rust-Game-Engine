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
