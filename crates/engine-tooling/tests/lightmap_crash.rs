//! A publish or a clear that stops at any step leaves a project that loads and that the next run
//! repairs (`docs/decisions/lightmap-baker.md`, Decision 5).
#![cfg(feature = "lightmap")]

#[path = "support/lightmap.rs"]
mod support;

use engine_tooling::lightmap::{BakeState, PublishOptions, PublishStep};
use support::{STARTS, Start, TestProject, crash};

const PUBLISH_STEPS: [PublishStep; 8] = [
    PublishStep::Pending,
    PublishStep::Payloads,
    PublishStep::Descriptor,
    PublishStep::Manifest,
    PublishStep::Scene,
    PublishStep::Record,
    PublishStep::Delete,
    PublishStep::Finish,
];

/// A clear writes no maps, so `Payloads` is not one of its steps.
const CLEAR_STEPS: [PublishStep; 8] = [
    PublishStep::Pending,
    PublishStep::Scene,
    PublishStep::Manifest,
    PublishStep::Descriptor,
    PublishStep::Bindings,
    PublishStep::Delete,
    PublishStep::Record,
    PublishStep::Finish,
];

/// Supplied maps need the consent of the user for the first bake only.
fn consent(start: Start, options: PublishOptions) -> PublishOptions {
    PublishOptions {
        replace_supplied: start == Start::Supplied,
        ..options
    }
}

fn baked(start: Start, shade: f32) -> TestProject {
    let project = TestProject::new(start);
    let options = consent(start, PublishOptions::default());
    let report = project.bake(shade, options).unwrap();
    assert!(report.warnings.is_empty());
    project.assert_baked(shade);
    project
}

fn crash_bake(project: &TestProject, shade: f32, options: PublishOptions) {
    let error = project.bake(shade, options).unwrap_err();
    assert_eq!(error.code(), "lightmap.fault");
    project.load();
}

fn bake_and_check(project: &TestProject, shade: f32) {
    let report = project.bake(shade, PublishOptions::default()).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    project.assert_baked(shade);
}

/// Clears and compares every byte with the project before its first bake.
fn clear_and_check(project: &TestProject, before: &TestProject) {
    let warnings = project.clear(PublishOptions::default()).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    project.load();
    assert_eq!(project.files(), before.files());
}

#[test]
fn a_crash_of_a_first_bake_is_repaired() {
    for start in STARTS {
        for step in PUBLISH_STEPS {
            let project = TestProject::new(start);
            crash_bake(&project, 1.0, consent(start, crash(step)));
            if step == PublishStep::Finish {
                project.assert_baked(1.0);
            } else {
                assert_eq!(
                    project.state(1.0),
                    BakeState::Incomplete,
                    "{start:?} {step:?}"
                );
            }
            bake_and_check(&project, 2.0);
            clear_and_check(&project, &TestProject::new(start));
        }
    }
}

#[test]
fn a_crash_of_a_first_bake_can_be_cleared() {
    for start in STARTS {
        for step in PUBLISH_STEPS {
            let project = TestProject::new(start);
            crash_bake(&project, 1.0, consent(start, crash(step)));
            clear_and_check(&project, &TestProject::new(start));
        }
    }
}

#[test]
fn a_crash_of_a_rebake_is_repaired() {
    for start in STARTS {
        for step in PUBLISH_STEPS {
            let project = baked(start, 1.0);
            crash_bake(&project, 2.0, crash(step));
            if step == PublishStep::Finish {
                project.assert_baked(2.0);
            } else {
                assert_eq!(project.state(2.0), BakeState::Incomplete);
            }
            // The same inputs again: the maps that are there already are used.
            bake_and_check(&project, 2.0);
            clear_and_check(&project, &TestProject::new(start));
        }
    }
}

#[test]
fn a_crash_of_a_clear_is_repaired_by_a_clear_or_a_bake() {
    for start in STARTS {
        for step in CLEAR_STEPS {
            for bake_next in [false, true] {
                let project = baked(start, 1.0);
                let error = project.clear(crash(step)).unwrap_err();
                assert_eq!(error.code(), "lightmap.fault");
                project.load();
                let state = project.preflight().unwrap();
                let cleared = step == PublishStep::Finish;
                let expected = match start {
                    _ if !cleared => BakeState::Incomplete,
                    Start::Supplied => BakeState::Supplied,
                    _ => BakeState::Missing,
                };
                assert_eq!(state, Some(expected), "{start:?} {step:?}");
                project.assert_bindings_have_maps();
                if bake_next {
                    let options = consent(start, PublishOptions::default());
                    project.bake(2.0, options).unwrap();
                    project.assert_baked(2.0);
                }
                if bake_next || !cleared {
                    clear_and_check(&project, &TestProject::new(start));
                }
            }
        }
    }
}

/// Every pair of steps, each crash with other inputs.
fn two_crashes(start: Start, rebake: bool) {
    for first in PUBLISH_STEPS {
        for second in PUBLISH_STEPS {
            let project = if rebake {
                baked(start, 1.0)
            } else {
                TestProject::new(start)
            };
            crash_bake(&project, 2.0, consent(start, crash(first)));
            // After a crash the records know the supplied maps, so no consent is needed.
            crash_bake(&project, 3.0, crash(second));
            bake_and_check(&project, 4.0);
            clear_and_check(&project, &TestProject::new(start));
        }
    }
}

// One test each, so that they run at the same time.
#[test]
fn two_crashes_of_a_first_bake_are_repaired() {
    two_crashes(Start::Empty, false);
}

#[test]
fn two_crashes_of_a_rebake_are_repaired() {
    two_crashes(Start::Empty, true);
}

#[test]
fn two_crashes_of_a_first_bake_over_supplied_maps_are_repaired() {
    two_crashes(Start::Supplied, false);
}

#[test]
fn two_crashes_of_a_rebake_over_supplied_maps_are_repaired() {
    two_crashes(Start::Supplied, true);
}

#[test]
fn a_crash_of_a_bake_and_then_of_a_clear_is_repaired() {
    for start in STARTS {
        for first in PUBLISH_STEPS {
            for second in CLEAR_STEPS {
                let project = TestProject::new(start);
                crash_bake(&project, 1.0, consent(start, crash(first)));
                project.clear(crash(second)).unwrap_err();
                project.load();
                if second == PublishStep::Finish {
                    assert_eq!(project.files(), TestProject::new(start).files());
                } else {
                    clear_and_check(&project, &TestProject::new(start));
                }
            }
        }
    }
}

#[test]
fn after_eight_crashes_only_a_clear_is_accepted() {
    let project = TestProject::new(Start::Empty);
    for shade in 1..=8 {
        crash_bake(&project, shade as f32, crash(PublishStep::Scene));
    }
    let before = project.files();
    let error = project.bake(9.0, PublishOptions::default()).unwrap_err();
    assert_eq!(error.code(), "lightmap.record");
    assert_eq!(project.files(), before);
    // A crash of the clear does not lock the scene up either.
    project.clear(crash(PublishStep::Scene)).unwrap_err();
    clear_and_check(&project, &TestProject::new(Start::Empty));
}

/// Puts the files of another bake over a project whose pending record stays, as a change of the
/// branch does.
fn switch_branch(project: &TestProject, shade: f32, start: Start) {
    for (path, bytes) in baked(start, shade).files() {
        project.write(&path, &bytes);
    }
}

#[test]
fn another_finished_record_beside_a_pending_one_keeps_its_owner() {
    for start in STARTS {
        let interrupted = || {
            let project = baked(start, 1.0);
            crash_bake(&project, 2.0, crash(PublishStep::Scene));
            switch_branch(&project, 3.0, start);
            project
        };
        let project = interrupted();
        // The record of bake 3 is replaced, and its maps are still there.
        crash_bake(&project, 4.0, crash(PublishStep::Record));
        bake_and_check(&project, 5.0);
        clear_and_check(&project, &TestProject::new(start));

        for step in CLEAR_STEPS {
            let project = interrupted();
            project.clear(crash(step)).unwrap_err();
            project.load();
            project.assert_bindings_have_maps();
            if step == PublishStep::Finish {
                assert_eq!(project.files(), TestProject::new(start).files());
            } else {
                clear_and_check(&project, &TestProject::new(start));
            }
        }
    }
}

#[test]
fn another_finished_record_does_not_exceed_the_limit_of_a_clear() {
    for step in CLEAR_STEPS {
        let project = TestProject::new(Start::Empty);
        for shade in 1..=8 {
            crash_bake(&project, shade as f32, crash(PublishStep::Scene));
        }
        switch_branch(&project, 9.0, Start::Empty);
        let before = project.files();
        let error = project.bake(10.0, PublishOptions::default()).unwrap_err();
        assert_eq!(error.code(), "lightmap.record");
        assert_eq!(project.files(), before);
        project.clear(crash(step)).unwrap_err();
        if step == PublishStep::Finish {
            assert_eq!(project.files(), TestProject::new(Start::Empty).files());
        } else {
            clear_and_check(&project, &TestProject::new(Start::Empty));
        }
    }
}

#[test]
fn attempts_that_left_nothing_do_not_count() {
    let project = TestProject::new(Start::Environment);
    for shade in 1..=20 {
        crash_bake(&project, shade as f32, crash(PublishStep::Pending));
    }
    bake_and_check(&project, 30.0);
    clear_and_check(&project, &TestProject::new(Start::Environment));
}
