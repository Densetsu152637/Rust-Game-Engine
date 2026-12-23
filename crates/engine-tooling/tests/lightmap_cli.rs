//! `engine project lightmaps` as a user runs it, and what `run()` leaves behind when it fails.
#![cfg(feature = "lightmap")]

#[path = "support/lightmap.rs"]
mod support;

use engine_lightmap::{BakeControl, BakePhase, BakePreset, BakeProgress, BakeSettings};
use engine_tooling::lightmap::{BakeState, CollectRequest, RunRequest, inspect, lock, run};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::num::NonZeroUsize;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use support::{SCENE, Start, TestProject};

struct Output {
    code: i32,
    json: Value,
    stderr: String,
}

impl Output {
    fn result(&self) -> &Value {
        &self.json["result"]
    }

    /// The code of the failure, after checking its envelope.
    fn failure(&self) -> &str {
        assert_eq!(self.json["ok"], false, "{}", self.json);
        let diagnostic = &self.result()["diagnostics"][0];
        assert_eq!(diagnostic["severity"], "error");
        assert!(!diagnostic["message"].as_str().unwrap().is_empty());
        diagnostic["code"].as_str().unwrap()
    }

    fn success(&self) -> &Value {
        assert_eq!(self.code, 0, "{}\n{}", self.json, self.stderr);
        assert_eq!(self.json["ok"], true);
        self.result()
    }
}

/// Runs `engine project <action> <manifest> <options>`. Stdout must hold one JSON line.
fn engine(project: &TestProject, action: &str, options: &[&OsStr]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["project", action])
        .arg(project.manifest())
        .args(options)
        .current_dir(project.outside())
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "one JSON envelope: {stdout}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(json["schema"], 1);
    assert_eq!(json["command"], format!("project {action}"));
    Output {
        code: output.status.code().unwrap(),
        json,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// `engine project lightmaps` with the settings of a quick bake.
fn draft(project: &TestProject, options: &[&str]) -> Output {
    let mut all = vec![OsStr::new("--preset"), OsStr::new("draft")];
    all.extend(options.iter().map(OsStr::new));
    engine(project, "lightmaps", &all)
}

fn clear(project: &TestProject, options: &[&str]) -> Output {
    let mut all = vec![OsStr::new("--clear")];
    all.extend(options.iter().map(OsStr::new));
    engine(project, "lightmaps", &all)
}

/// A project whose floor is marked for the bake.
fn marked(start: Start) -> TestProject {
    let project = TestProject::new(start);
    project.edit_entity("floor", |floor| floor["LightmapStatic"] = json!({}));
    project
}

fn assert_state(project: &TestProject, state: &str) {
    let found = draft(project, &["--check"]);
    assert_eq!(found.result()["state"], state, "{}", found.json);
    if state == "fresh" {
        found.success();
    } else {
        assert_eq!(found.code, 1);
        assert_eq!(found.failure(), format!("lightmap.state.{state}"));
    }
}

#[test]
fn a_scene_is_baked_checked_rebaked_and_cleared() {
    let project = marked(Start::Empty);
    let before = project.files();
    assert_state(&project, "missing");
    assert_eq!(project.files(), before, "a check writes nothing");

    let baked = draft(&project, &[]);
    let result = baked.success();
    assert_eq!(result["state_before"], "missing");
    assert_eq!(result["state"], "fresh");
    assert_eq!(result["baked"], true);
    assert_eq!(result["cameras_set"], json!(["camera", "second"]));
    assert_eq!(result["record"]["scene"], SCENE);
    assert_eq!(result["record"]["receivers"], 1);
    assert!(result["stats"]["rays"].as_u64().unwrap() > 0);
    assert!(result["note"].as_str().unwrap().contains("reload"));
    assert!(baked.stderr.contains("Tracing: "), "{}", baked.stderr);
    project.load();
    project.assert_bindings_have_maps();
    assert_state(&project, "fresh");
    // The settings are inputs too, and these are the default ones.
    let other = engine(&project, "lightmaps", &[OsStr::new("--check")]);
    assert_eq!(other.failure(), "lightmap.state.stale");

    project.edit_entity("floor", |floor| {
        floor["Transform"]["position"] = json!([0, 0, 1]);
    });
    assert_state(&project, "stale");
    let rebaked = draft(&project, &[]);
    assert_eq!(rebaked.success()["state_before"], "stale");
    assert_state(&project, "fresh");

    let files = project.files();
    let second = draft(&project, &[]);
    assert_eq!(second.success()["baked"], false);
    assert_eq!(second.result()["stats"], Value::Null);
    assert_eq!(second.result()["record"], rebaked.result()["record"]);
    assert_eq!(project.files(), files, "equal inputs write nothing");
    let forced = draft(&project, &["--force"]);
    assert_eq!(forced.success()["baked"], true);
    assert_eq!(forced.result()["state_before"], "fresh");
    assert_eq!(
        forced.result()["record"]["maps"],
        rebaked.result()["record"]["maps"]
    );

    assert_eq!(clear(&project, &[]).success()["cleared"], true);
    assert!(project.maps().is_empty());
    project.load();
    assert_state(&project, "missing");
}

#[test]
fn a_clone_without_the_maps_is_repaired_by_a_plain_bake() {
    let project = marked(Start::Empty);
    draft(&project, &[]).success();
    let files = project.files();
    for map in project.maps() {
        fs::remove_file(project.root().join(map)).unwrap();
    }
    assert!(engine_project::Project::load(project.manifest()).is_err());
    assert_state(&project, "incomplete");
    assert_eq!(draft(&project, &[]).success()["state_before"], "incomplete");
    project.load();
    assert_state(&project, "fresh");
    assert_eq!(project.files(), files);
}

#[test]
fn a_bake_is_fresh_when_only_the_second_camera_names_an_environment() {
    let project = marked(Start::Environment);
    project.edit_entity("camera", |camera| {
        camera["Camera3D"] = json!({"active": true});
    });
    project.edit_entity("second", |camera| {
        camera["Camera3D"]["lighting"] = json!({"indirect": "gi"});
    });
    let baked = draft(&project, &[]);
    assert_eq!(baked.success()["cameras_set"], json!(["camera"]));
    // The coefficients of the fixture do not belong to its cube.
    let warnings = baked.result()["warnings"].as_array().unwrap();
    let warning = warnings
        .iter()
        .find(|warning| warning["code"] == "lightmap.warning.environment")
        .unwrap();
    let message = warning["message"].as_str().unwrap();
    assert!(message.contains("Compute the coefficients"), "{message}");
    assert!(baked.stderr.contains(message), "{}", baked.stderr);
    assert_state(&project, "fresh");
    project.load();
}

#[test]
fn a_scene_with_an_atmosphere_is_baked_and_goes_stale_with_it() {
    let project = marked(Start::Empty);
    project.edit_entity("crate", |sun| sun["DirectionalLight"] = json!({"lux": 3}));
    let atmosphere = |value: Value| {
        project.edit_entity("camera", |camera| {
            camera["Camera3D"]["atmosphere"] = value;
        });
    };
    atmosphere(json!({"planet_radius": 0}));
    let before = project.files();
    let refused = draft(&project, &[]);
    assert_eq!(refused.code, 1);
    assert_eq!(refused.failure(), "camera3d.atmosphere.invalid");
    assert_eq!(project.files(), before);

    atmosphere(json!({}));
    let baked = draft(&project, &[]);
    let warnings = baked.success()["warnings"].as_array().unwrap();
    let warning = warnings
        .iter()
        .find(|warning| warning["code"] == "lightmap.warning.atmosphere")
        .unwrap();
    // The other camera has none.
    assert!(warning["message"].as_str().unwrap().contains("second"));
    assert_state(&project, "fresh");
    project.load();

    atmosphere(json!({"aerial_perspective_scale": 2}));
    assert_state(&project, "fresh");
    atmosphere(json!({"mie_scattering": 2e-5}));
    assert_state(&project, "stale");
}

#[test]
fn supplied_maps_are_replaced_only_on_request_and_come_back() {
    let project = marked(Start::Supplied);
    let before = project.files();
    assert_state(&project, "supplied");
    let refused = draft(&project, &[]);
    assert_eq!((refused.code, refused.failure()), (1, "lightmap.supplied"));
    let refused = clear(&project, &["--replace-supplied"]);
    assert_eq!((refused.code, refused.failure()), (1, "lightmap.supplied"));
    assert_eq!(project.files(), before);

    draft(&project, &["--replace-supplied"]).success();
    assert_state(&project, "fresh");
    clear(&project, &[]).success();
    let former: Value = serde_json::from_slice(&before[SCENE]).unwrap();
    assert_eq!(project.read(SCENE), former);
    assert_state(&project, "supplied");
}

#[test]
fn a_second_bake_is_refused_while_the_lock_is_held() {
    let project = marked(Start::Empty);
    let before = project.files();
    let held = lock(project.root()).unwrap();
    for refused in [draft(&project, &[]), clear(&project, &[])] {
        assert_eq!((refused.code, refused.failure()), (1, "lightmap.busy"));
    }
    // A check needs no lock.
    assert_state(&project, "missing");
    drop(held);
    assert_eq!(project.files(), before);
    draft(&project, &[]).success();
}

#[test]
fn wrong_arguments_exit_with_2_before_anything_is_touched() {
    let project = marked(Start::Empty);
    for options in [
        &["--samples", "3"][..],
        &["--density", "0"],
        &["--threads", "300"],
        &["--check", "--force"],
        &["--clear", "--check"],
        &["--bogus"],
    ] {
        let refused = draft(&project, options);
        assert_eq!(refused.code, 2, "{options:?}");
        assert_eq!(refused.failure(), "command.arguments", "{options:?}");
    }
    assert!(!project.root().join(".lightmap-bake.lock").exists());
    let outside = draft(&project, &["--scene", "../outside.json"]);
    assert_eq!(outside.code, 1);
    assert_eq!(outside.failure(), "project.path.outside_root");
}

// Tools with the Steam backend refuse a manifest without a `steam` block first.
#[cfg(not(feature = "steam"))]
#[test]
fn a_package_warns_about_lightmaps_that_are_not_fresh() {
    let package = |project: &TestProject| {
        let output = engine(
            project,
            "package",
            &[project.outside().join("out").as_os_str()],
        );
        // The fixture has no crate, so the package stops right after the check.
        assert_eq!(output.failure(), "project.rust.missing");
        output.stderr
    };
    let plain = TestProject::new(Start::Supplied);
    let stderr = package(&plain);
    assert!(!stderr.contains("lightmaps"), "{stderr}");

    let project = marked(Start::Empty);
    let stderr = package(&project);
    assert!(stderr.contains("no baked lightmaps"), "{stderr}");
    engine(&project, "lightmaps", &[]).success();
    let stderr = package(&project);
    assert!(!stderr.contains("lightmaps"), "{stderr}");
    project.edit_entity("floor", |floor| {
        floor["Transform"]["position"] = json!([0, 0, 1]);
    });
    let stderr = package(&project);
    assert!(stderr.contains("do not belong to this content"), "{stderr}");
}

fn request() -> RunRequest {
    RunRequest {
        collect: CollectRequest {
            settings: BakeSettings::preset(BakePreset::Draft),
            ..CollectRequest::default()
        },
        ..RunRequest::default()
    }
}

/// Runs a bake with `progress`, which may set the cancel flag, and returns the code of its error.
fn failing_run(
    project: &TestProject,
    cancel: &AtomicBool,
    progress: &(dyn Fn(BakeProgress) + Sync),
) -> String {
    let control = BakeControl {
        threads: NonZeroUsize::new(2).unwrap(),
        cancel,
        progress,
    };
    let error = run(&project.manifest(), &request(), &control).expect_err("the run must fail");
    // Whatever stopped it, the lock is free again.
    drop(lock(project.root()).unwrap());
    error.code().to_owned()
}

#[test]
fn a_cancelled_bake_changes_no_file_at_any_stage() {
    // Once in a new project, and once over an older bake.
    for baked in [false, true] {
        let project = marked(Start::Environment);
        if baked {
            draft(&project, &[]).success();
            project.edit_entity("floor", |floor| {
                floor["Transform"]["position"] = json!([0, 0, 1]);
            });
        }
        let before = project.files();
        let cancel = AtomicBool::new(true);
        assert_eq!(
            failing_run(&project, &cancel, &|_| panic!("nothing may run")),
            "lightmap.cancelled"
        );
        assert_eq!(project.files(), before);
        for phase in [BakePhase::Prepare, BakePhase::Trace, BakePhase::Filter] {
            let cancel = AtomicBool::new(false);
            let stop = |progress: BakeProgress| {
                if progress.phase == phase && progress.done == progress.total {
                    cancel.store(true, Ordering::Release);
                }
            };
            assert_eq!(
                failing_run(&project, &cancel, &stop),
                "lightmap.cancelled",
                "{phase:?}"
            );
            assert_eq!(project.files(), before, "{phase:?}");
        }
    }
}

#[test]
fn an_error_at_any_stage_changes_no_file() {
    let fails = |project: &TestProject, code: &str| {
        let before = project.files();
        let cancel = AtomicBool::new(false);
        assert_eq!(failing_run(project, &cancel, &|_| {}), code);
        assert_eq!(project.files(), before, "{code}");
    };
    // Reading the scene.
    fails(&TestProject::new(Start::Empty), "lightmap.static.missing");
    // Laying out the maps.
    let project = marked(Start::Empty);
    project.edit("panel.json", |mesh| {
        mesh["uv2"] = json!([[0, 2], [2, 2], [2, 0], [0, 0]]);
    });
    fails(&project, "lightmap.uv2.invalid");
    // Deciding what to publish, after the bake.
    let project = marked(Start::Empty);
    let foreign = project.root().join(TestProject::baked("indirect.json"));
    fs::create_dir_all(foreign.parent().unwrap()).unwrap();
    fs::write(foreign, "{}").unwrap();
    fails(&project, "lightmap.record");
}

#[test]
fn a_scene_that_is_saved_during_the_bake_wins() {
    let project = marked(Start::Empty);
    let cancel = AtomicBool::new(false);
    let save = |progress: BakeProgress| {
        if progress.phase == BakePhase::Filter && progress.done == 0 {
            project.edit(SCENE, |scene| scene["entities"][4]["name"] = json!("saved"));
        }
    };
    assert_eq!(failing_run(&project, &cancel, &save), "lightmap.conflict");
    assert_eq!(project.read(SCENE)["entities"][4]["name"], "saved");
    assert!(project.maps().is_empty());
    let found = inspect(&project.manifest(), &request().collect).unwrap();
    assert_eq!(found.state, BakeState::Missing);
}
