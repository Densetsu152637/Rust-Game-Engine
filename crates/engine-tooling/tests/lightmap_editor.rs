//! The lightmap tasks of the editor's host on a real project.
#![cfg(feature = "lightmap")]

#[path = "support/lightmap.rs"]
mod support;

use engine_editor::{
    LightmapAction, LightmapFailure, LightmapQuality, LightmapReport, LightmapRequest,
    LightmapState, LightmapStatus, PlayHost,
};
use engine_tooling::lightmap::lock;
use engine_tooling::play_host::{NativePlayHost, PlayMode};
use serde_json::json;
use std::time::{Duration, Instant};
use support::{SCENE, Start, TestProject};

const BAKE: LightmapAction = LightmapAction::Bake {
    force: false,
    replace_supplied: false,
};

fn marked(start: Start) -> TestProject {
    let project = TestProject::new(start);
    project.edit_entity("floor", |floor| floor["LightmapStatic"] = json!({}));
    project
}

/// Runs one task as the editor does: it starts it and polls.
fn perform(project: &TestProject, action: LightmapAction) -> LightmapStatus {
    let mut host = NativePlayHost::with_mode(PlayMode::Headless);
    assert!(host.offers_lightmaps());
    host.start_lightmaps(LightmapRequest {
        manifest: project.manifest(),
        scene: SCENE.into(),
        quality: LightmapQuality::Draft,
        action,
    })
    .unwrap();
    let start = Instant::now();
    loop {
        match host.poll_lightmaps().unwrap() {
            LightmapStatus::Running(_) => {}
            status => {
                assert_eq!(host.poll_lightmaps().unwrap(), LightmapStatus::Idle);
                return status;
            }
        }
        assert!(start.elapsed().as_secs() < 120, "the task must end");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn report(status: LightmapStatus) -> LightmapReport {
    match status {
        LightmapStatus::Finished(report) => report,
        other => panic!("{other:?}"),
    }
}

fn failure(status: LightmapStatus) -> LightmapFailure {
    match status {
        LightmapStatus::Failed(failure) => failure,
        other => panic!("{other:?}"),
    }
}

fn state(project: &TestProject) -> Option<LightmapState> {
    let found = report(perform(project, LightmapAction::Check));
    assert!(!found.changed);
    found.state
}

#[test]
fn the_editor_checks_bakes_and_clears_a_scene() {
    let project = marked(Start::Empty);
    let before = project.files();
    assert_eq!(state(&project), Some(LightmapState::Missing));
    assert_eq!(project.files(), before, "a check writes nothing");

    let baked = report(perform(&project, BAKE));
    assert_eq!(
        (baked.state, baked.changed),
        (Some(LightmapState::Fresh), true)
    );
    assert!(
        baked.notes[0].contains("Cameras that now use"),
        "{:?}",
        baked.notes
    );
    project.load();
    project.assert_bindings_have_maps();
    assert_eq!(state(&project), Some(LightmapState::Fresh));
    assert!(!report(perform(&project, BAKE)).changed, "nothing to do");

    project.edit_entity("floor", |floor| {
        floor["Transform"]["position"] = json!([0, 0, 1]);
    });
    assert_eq!(state(&project), Some(LightmapState::Stale));
    project.edit_entity("floor", |floor| {
        floor["Transform"]["position"] = json!([0, 0, 0]);
    });

    let cleared = report(perform(&project, LightmapAction::Clear));
    assert_eq!((cleared.state, cleared.changed), (None, true));
    assert!(project.maps().is_empty());
    assert_eq!(state(&project), Some(LightmapState::Missing));
}

#[test]
fn supplied_lightmaps_are_replaced_only_on_request() {
    let project = marked(Start::Supplied);
    let before = project.files();
    assert_eq!(state(&project), Some(LightmapState::Supplied));
    let refused = failure(perform(&project, BAKE));
    assert_eq!(refused.code, "lightmap.supplied");
    assert_eq!(project.files(), before);
    let replace = LightmapAction::Bake {
        force: false,
        replace_supplied: true,
    };
    assert!(report(perform(&project, replace)).changed);
    report(perform(&project, LightmapAction::Clear));
    assert_eq!(state(&project), Some(LightmapState::Supplied));
}

#[test]
fn failures_have_their_code_and_say_what_to_do() {
    let project = marked(Start::Empty);
    let before = project.files();
    let held = lock(project.root()).unwrap();
    for action in [BAKE, LightmapAction::Clear] {
        assert!(failure(perform(&project, action)).is_busy());
    }
    drop(held);
    assert_eq!(project.files(), before);

    let unmarked = TestProject::new(Start::Empty);
    let nothing = failure(perform(&unmarked, BAKE));
    assert_eq!(nothing.code, "lightmap.static.missing");
    assert!(
        nothing.message.contains("Add LightmapStatic"),
        "{}",
        nothing.message
    );
}
