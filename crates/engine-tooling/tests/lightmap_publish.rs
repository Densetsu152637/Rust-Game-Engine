//! Publishing, inspecting and clearing a bake, and what crafted project files cannot do
//! (`docs/decisions/lightmap-baker.md`, Decision 5).
#![cfg(feature = "lightmap")]

#[path = "support/lightmap.rs"]
mod support;

use engine_lightmap::{Region, SkyMode};
use engine_tooling::lightmap::{
    BakeRecord, BakeState, FaultKind, LightmapToolError, PublishOptions, PublishStep, ToolWarning,
    lock, preflight, publish,
};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use support::{STARTS, Start, TestProject, created_asset, fault, hash, output};

const REPLACE: PublishOptions = PublishOptions {
    replace_supplied: true,
    fault: None,
};

fn options() -> PublishOptions {
    PublishOptions::default()
}

fn baked(start: Start) -> TestProject {
    let project = TestProject::new(start);
    project.bake(1.0, REPLACE).unwrap();
    project
}

/// Runs everything that writes and checks that each call fails with `code` and changes nothing.
fn refused(project: &TestProject, code: &str) {
    let before = project.files();
    let bake = project.bake(2.0, options()).unwrap_err();
    assert_eq!(bake.code(), code, "{bake}");
    let clear = project.clear(options()).unwrap_err();
    assert_eq!(clear.code(), code, "{clear}");
    assert_eq!(project.files(), before);
    let outside = fs::read(project.outside().join("outside.json")).unwrap();
    assert_eq!(outside, b"outside");
}

// The lock.

#[test]
fn the_lock_is_exclusive_and_belongs_to_one_project() {
    let project = TestProject::new(Start::Empty);
    let other = TestProject::new(Start::Empty);
    let held = lock(project.root()).unwrap();
    let error = lock(project.root()).err().unwrap();
    assert!(matches!(error, LightmapToolError::Busy));
    let error = publish(&held, &other.collected("a"), &output(1.0), options()).unwrap_err();
    assert_eq!(error.code(), "lightmap.lock");
    assert_eq!(other.files(), TestProject::new(Start::Empty).files());
    drop(held);
    lock(project.root()).unwrap();
}

#[test]
fn a_lock_file_that_is_not_a_file_is_refused() {
    let project = TestProject::new(Start::Empty);
    fs::create_dir(project.root().join(".lightmap-bake.lock")).unwrap();
    assert_eq!(lock(project.root()).err().unwrap().code(), "lightmap.path");
}

// The five states.

#[test]
fn a_scene_is_missing_then_fresh_then_stale() {
    for start in [Start::Empty, Start::Environment] {
        let project = TestProject::new(start);
        assert_eq!(project.preflight().unwrap(), Some(BakeState::Missing));
        assert_eq!(project.state(1.0), BakeState::Missing);
        project.bake(1.0, options()).unwrap();
        project.assert_baked(1.0);
        assert_eq!(project.state(2.0), BakeState::Stale);
        // Naming the startup scene is the same as leaving it out.
        let scene = Some(Path::new(support::SCENE));
        assert_eq!(preflight(&project.manifest(), scene).unwrap(), None);
    }
}

#[test]
fn a_change_of_any_output_is_incomplete() {
    let map = |project: &TestProject| project.root().join(&project.maps()[0]);
    let changes: [&dyn Fn(&TestProject); 8] = [
        &|project| fs::remove_file(map(project)).unwrap(),
        &|project| fs::write(map(project), "damaged").unwrap(),
        &|project| {
            let mut bytes = fs::read(map(project)).unwrap();
            bytes[5] ^= 1;
            fs::write(map(project), bytes).unwrap();
        },
        &|project| {
            project.edit_entity("floor", |c| c["MeshLightmap"]["lightmap"] = json!(1));
        },
        &|project| {
            project.edit_entity("wall", |c| {
                c.as_object_mut().unwrap().remove("MeshLightmap");
            });
        },
        &|project| {
            project.edit_entity("second", |c| c["Camera3D"] = json!({}));
        },
        &|project| {
            // The editor copies an entity with its binding.
            let copied = project.read(support::SCENE)["entities"][1]["components"].clone();
            project.edit_entity("crate", |c| *c = copied);
        },
        &|project| {
            project.edit(&TestProject::baked("indirect.json"), |descriptor| {
                descriptor["lightmaps"].as_array_mut().unwrap().pop();
            });
        },
    ];
    for (index, change) in changes.iter().enumerate() {
        let project = baked(Start::Empty);
        change(&project);
        assert_eq!(
            project.preflight().unwrap(),
            Some(BakeState::Incomplete),
            "change {index}"
        );
        assert_eq!(project.state(1.0), BakeState::Incomplete);
        project.bake(1.0, options()).unwrap();
        project.assert_baked(1.0);
        project.clear(options()).unwrap();
        project.load();
        assert!(project.maps().is_empty());
        let scene = String::from_utf8(project.files()[support::SCENE].clone()).unwrap();
        assert!(!scene.contains("MeshLightmap"), "change {index}: {scene}");
    }
}

#[test]
fn supplied_lightmaps_are_replaced_only_with_consent_and_come_back() {
    let project = TestProject::new(Start::Supplied);
    assert_eq!(project.preflight().unwrap(), Some(BakeState::Supplied));
    refused(&project, "lightmap.supplied");
    project.bake(1.0, REPLACE).unwrap();
    project.assert_baked(1.0);
    project.bake(2.0, options()).unwrap();
    project.assert_baked(2.0);
    project.clear(options()).unwrap();
    assert_eq!(project.files(), TestProject::new(Start::Supplied).files());
}

#[test]
fn a_binding_or_map_added_after_a_bake_is_supplied() {
    let project = baked(Start::Environment);
    project.edit_entity("crate", |c| c["MeshLightmap"] = json!({"lightmap": 0}));
    assert_eq!(project.preflight().unwrap(), Some(BakeState::Supplied));
    refused(&project, "lightmap.supplied");

    let project = baked(Start::Environment);
    project.edit("gi.json", |descriptor| {
        let maps = descriptor["lightmaps"].as_array_mut().unwrap();
        maps.push(json!({"size": [1, 1], "path": "sky.rgb32f"}));
    });
    assert_eq!(project.preflight().unwrap(), Some(BakeState::Supplied));
    refused(&project, "lightmap.supplied");
}

// What a publish writes.

#[test]
fn every_camera_and_receiver_changes_in_one_publish() {
    for start in STARTS {
        let project = TestProject::new(start);
        let report = project.bake(1.0, REPLACE).unwrap();
        let asset = match start {
            Start::Empty => created_asset(),
            _ => "gi".to_owned(),
        };
        assert_eq!(report.record.asset, asset);
        assert_eq!(report.record.created_asset, start == Start::Empty);
        let on_disk = project.read(&TestProject::baked("bake.json"));
        let on_disk: BakeRecord = serde_json::from_value(on_disk).unwrap();
        assert_eq!(on_disk, report.record);
        let scene = project.read(support::SCENE);
        let components = |index: usize| &scene["entities"][index]["components"];
        for camera in [0, 2] {
            assert_eq!(
                components(camera)["Camera3D"]["lighting"]["indirect"],
                asset.as_str()
            );
        }
        assert_eq!(
            components(1)["MeshLightmap"],
            json!({"version": 1, "lightmap": 0, "scale": [0.5, 1.0], "offset": [0.5, 0.0], "mode": "replace"})
        );
        assert_eq!(components(3)["MeshLightmap"]["lightmap"], 1);
        assert!(components(4).get("MeshLightmap").is_none());
        for (index, map) in report.record.payloads.iter().enumerate() {
            let bytes = fs::read(project.root().join(TestProject::baked(&map.file))).unwrap();
            assert_eq!(map.hash, hash(&bytes));
            assert_eq!(map.file, format!("lm-{}-{index}.rgb9e5", &map.hash[..16]));
            // Little-endian words: grey 1 is 0x84020100, grey 101 is 0xb6532994.
            let word = [[0x00, 0x01, 0x02, 0x84], [0x94, 0x29, 0x53, 0xb6]][index];
            assert_eq!(bytes, word.repeat(4 * 2));
        }
        let descriptor = match start {
            Start::Empty => TestProject::baked("indirect.json"),
            _ => "gi.json".to_owned(),
        };
        for map in project.read(&descriptor)["lightmaps"].as_array().unwrap() {
            assert_eq!(map["format"], "rgb9e5");
        }
    }
}

#[test]
fn a_bake_without_the_sky_adds_to_the_ambient_light() {
    let project = TestProject::new(Start::Empty);
    let mut collected = project.collected("a");
    collected.settings.sky = SkyMode::Realtime;
    let held = lock(project.root()).unwrap();
    publish(&held, &collected, &output(1.0), options()).unwrap();
    let scene = project.read(support::SCENE);
    let binding = &scene["entities"][1]["components"]["MeshLightmap"];
    assert_eq!(binding["mode"], "add");
}

#[test]
fn only_the_changed_values_of_a_file_change() {
    let project = TestProject::new(Start::Environment);
    // One line per entity, odd spaces and numbers, as a person writes it.
    let scene = r#"{ "schema": 1, "scene_id": "Main Level",
  "entities": [
    {"name":"camera", "id":"camera", "components":{"Camera3D":{"lighting":{"exposure":1.50e0,  "indirect":"gi"}}, "Transform":{"position":[0,0,4.0]}}},
    {"id":"floor",   "name":"The \"floor\"", "components":{"Transform":{"position":[0,0,0]}, "MeshRenderer":{"mesh":"panel"}}},
    {"id":"wall",   "name":"wall", "components":{"Transform":{"position":[0,0,0]}, "MeshRenderer":{"mesh":"panel"}}}
  ] }"#;
    project.write(support::SCENE, scene.as_bytes());
    let before = project.files();
    project.bake(1.0, options()).unwrap();
    project.assert_baked(1.0);
    let baked = String::from_utf8(project.files()[support::SCENE].clone()).unwrap();
    let old: Vec<&str> = scene.lines().collect();
    let new: Vec<&str> = baked.lines().collect();
    assert_eq!(old.len(), new.len());
    assert_eq!(old[..3], new[..3]);
    for line in [3, 4] {
        let kept = old[line].split("}}}").next().unwrap();
        assert!(new[line].starts_with(kept), "{}", new[line]);
    }
    assert_eq!(project.files()["project.json"], before["project.json"]);
    project.clear(options()).unwrap();
    assert_eq!(project.files(), before);
}

#[test]
fn the_same_result_keeps_the_same_maps() {
    let project = baked(Start::Empty);
    let before = project.files();
    let report = project.bake(1.0, options()).unwrap();
    assert!(report.warnings.is_empty());
    assert_eq!(project.files(), before);
}

#[test]
fn a_rebake_after_the_editor_wrote_old_bindings_keeps_the_state_to_restore() {
    let project = baked(Start::Supplied);
    // An editor that was open during the bake saves the scene that it had loaded.
    let old = TestProject::new(Start::Supplied).files()[support::SCENE].clone();
    project.write(support::SCENE, &old);
    assert_eq!(project.preflight().unwrap(), Some(BakeState::Incomplete));
    project.bake(2.0, options()).unwrap();
    project.assert_baked(2.0);
    project.clear(options()).unwrap();
    assert_eq!(project.files(), TestProject::new(Start::Supplied).files());
}

// Bakes of an earlier version, which wrote RGB32F maps.

#[test]
fn an_rgb32f_bake_is_fresh_and_the_next_bake_replaces_it() {
    for start in STARTS {
        let project = TestProject::new(start);
        project.bake_rgb32f(1.0, REPLACE);
        project.load();
        assert_eq!(project.preflight().unwrap(), None, "{start:?}");
        assert_eq!(project.state(1.0), BakeState::Fresh);
        assert_eq!(project.state(2.0), BakeState::Stale);
        let old = project.maps();
        assert!(old.iter().all(|map| map.ends_with(".rgb32f")), "{old:?}");

        // Neither needs consent, and `assert_baked` finds no other map on disk.
        for shade in [1.0, 2.0] {
            let report = project.bake(shade, options()).unwrap();
            assert!(report.warnings.is_empty(), "{:?}", report.warnings);
            project.assert_baked(shade);
        }
        project.clear(options()).unwrap();
        assert_eq!(project.files(), TestProject::new(start).files());
    }
}

#[test]
fn an_rgb32f_bake_can_be_cleared() {
    for start in STARTS {
        let project = TestProject::new(start);
        project.bake_rgb32f(1.0, REPLACE);
        assert!(project.clear(options()).unwrap().is_empty(), "{start:?}");
        assert_eq!(project.files(), TestProject::new(start).files());
    }
}

#[test]
fn a_failed_or_interrupted_bake_over_an_rgb32f_one_can_be_repaired() {
    for start in STARTS {
        for step in [
            PublishStep::Pending,
            PublishStep::Payloads,
            PublishStep::Descriptor,
            PublishStep::Scene,
            PublishStep::Record,
            PublishStep::Delete,
        ] {
            let project = TestProject::new(start);
            project.bake_rgb32f(1.0, REPLACE);
            let before = project.files();
            if step != PublishStep::Delete {
                let failed = project.bake(2.0, fault(step, FaultKind::Error));
                failed.unwrap_err();
                assert_eq!(project.files(), before, "{start:?} {step:?}");
            }
            let crashed = project.bake(2.0, fault(step, FaultKind::Crash));
            crashed.unwrap_err();
            project.load();
            assert_eq!(project.preflight().unwrap(), Some(BakeState::Incomplete));
            project.bake(3.0, options()).unwrap();
            project.assert_baked(3.0);
            project.clear(options()).unwrap();
            assert_eq!(project.files(), TestProject::new(start).files());
        }
    }
}

#[test]
fn a_map_file_that_the_records_do_not_match_is_never_deleted() {
    // Valid names that no record lists, beside an old bake and with the content of its maps.
    let project = TestProject::new(Start::Empty);
    project.bake_rgb32f(1.0, options());
    let mut mine = Vec::new();
    for map in project.maps() {
        let copy = map.replace(".rgb32f", ".rgb9e5");
        project.write(&copy, &project.files()[&map]);
        mine.push(copy);
    }
    assert!(project.bake(2.0, options()).unwrap().warnings.is_empty());
    assert!(project.clear(options()).unwrap().is_empty());
    assert_eq!(project.maps(), mine);

    // A record that states the other format: the hash is right, the length is not.
    let project = baked(Start::Empty);
    let map = project.maps()[0].clone();
    let renamed = map.replace(".rgb9e5", ".rgb32f");
    let rename = |value: &mut Value| {
        let text = value.as_str().unwrap().replace(".rgb9e5", ".rgb32f");
        *value = json!(text);
    };
    fs::rename(project.root().join(&map), project.root().join(&renamed)).unwrap();
    let mut index = 0;
    project.edit(&TestProject::baked("bake.json"), |record| {
        let payloads = record["payloads"].as_array_mut().unwrap();
        let listed = |payload: &Value| map.ends_with(payload["file"].as_str().unwrap());
        index = payloads.iter().position(listed).unwrap();
        rename(&mut payloads[index]["file"]);
    });
    project.edit(&TestProject::baked("indirect.json"), |descriptor| {
        let entry = &mut descriptor["lightmaps"][index];
        rename(&mut entry["path"]);
        entry.as_object_mut().unwrap().remove("format");
    });
    assert_eq!(project.preflight().unwrap(), Some(BakeState::Incomplete));
    let path = project.root().join(&renamed);
    let warnings = project.clear(options()).unwrap();
    assert_eq!(
        warnings,
        [ToolWarning::FileNotDeleted { path: path.clone() }]
    );
    assert!(path.exists());
}

#[test]
fn another_format_in_the_descriptor_than_in_the_record_is_incomplete() {
    let project = baked(Start::Environment);
    project.edit("gi.json", |descriptor| {
        let entry = descriptor["lightmaps"][0].as_object_mut().unwrap();
        entry.remove("format");
    });
    assert_eq!(project.preflight().unwrap(), Some(BakeState::Incomplete));
    project.bake(1.0, options()).unwrap();
    project.assert_baked(1.0);
}

#[test]
fn supplied_rgb9e5_maps_come_back_with_their_format() {
    let supply = |project: &TestProject| {
        project.write("mine.rgb9e5", &[0; 4]);
        project.edit("gi.json", |descriptor| {
            for map in descriptor["lightmaps"].as_array_mut().unwrap() {
                *map = json!({"size": [1, 1], "path": "mine.rgb9e5", "format": "rgb9e5"});
            }
        });
        project.load();
    };
    let project = TestProject::new(Start::Supplied);
    supply(&project);
    refused(&project, "lightmap.supplied");
    project.bake(1.0, REPLACE).unwrap();
    project.assert_baked(1.0);
    project.clear(options()).unwrap();
    let expected = TestProject::new(Start::Supplied);
    supply(&expected);
    assert_eq!(project.files(), expected.files());
}

// Refusals and failures.

#[test]
fn a_source_that_changed_since_it_was_collected_is_a_conflict() {
    for path in ["project.json", support::SCENE, "gi.json"] {
        let project = TestProject::new(Start::Environment);
        let collected = project.collected("a");
        let mut text = project.files()[path].clone();
        text.push(b'\n');
        project.write(path, &text);
        let before = project.files();
        let held = lock(project.root()).unwrap();
        let error = publish(&held, &collected, &output(1.0), options()).unwrap_err();
        assert_eq!(error.code(), "lightmap.conflict");
        assert!(
            error
                .to_string()
                .contains(Path::new(path).file_name().unwrap().to_str().unwrap())
        );
        assert_eq!(project.files(), before);
    }
}

#[test]
fn a_camera_with_another_asset_is_refused_by_name() {
    let project = TestProject::new(Start::Environment);
    project.write("other.json", &project.files()["gi.json"]);
    project.edit("project.json", |manifest| {
        let assets = manifest["assets"].as_array_mut().unwrap();
        assets.push(json!({"id": "other", "kind": "indirect", "path": "other.json"}));
    });
    project.edit_entity("second", |c| {
        c["Camera3D"]["lighting"] = json!({"indirect": "other"});
    });
    let error = project.bake(1.0, options()).unwrap_err();
    assert_eq!(error.code(), "lightmap.camera.conflict");
    assert_eq!(
        error.to_string(),
        "camera second uses other, but the bake targets gi"
    );
    refused(&project, "lightmap.camera.conflict");
}

#[test]
fn a_scene_without_a_camera_is_refused() {
    let project = TestProject::new(Start::Empty);
    for camera in ["camera", "second"] {
        project.edit_entity(camera, |c| {
            c.as_object_mut().unwrap().remove("Camera3D");
        });
    }
    let before = project.files();
    let error = project.bake(1.0, options()).unwrap_err();
    assert_eq!(error.code(), "lightmap.camera.missing");
    assert_eq!(project.files(), before);
}

#[test]
fn an_error_before_the_record_restores_every_file() {
    let steps = [
        PublishStep::Pending,
        PublishStep::Payloads,
        PublishStep::Descriptor,
        PublishStep::Manifest,
        PublishStep::Scene,
        PublishStep::Record,
    ];
    for start in STARTS {
        for step in steps {
            let with_fault = PublishOptions {
                replace_supplied: true,
                ..fault(step, FaultKind::Error)
            };
            let project = TestProject::new(start);
            let before = project.files();
            let error = project.bake(1.0, with_fault).unwrap_err();
            assert_eq!(error.code(), "lightmap.fault");
            assert_eq!(project.files(), before, "{start:?} {step:?}");
            assert!(!project.root().join("assets").exists());

            project.bake(1.0, REPLACE).unwrap();
            let before = project.files();
            project.bake(2.0, with_fault).unwrap_err();
            assert_eq!(project.files(), before, "{start:?} {step:?}");
            project.assert_baked(1.0);

            // After a crash it goes back to the state of the crash, which can still be repaired.
            project
                .bake(3.0, fault(step, FaultKind::Crash))
                .unwrap_err();
            let before = project.files();
            project.bake(4.0, with_fault).unwrap_err();
            assert_eq!(project.files(), before, "{start:?} {step:?}");
            project.bake(5.0, options()).unwrap();
            project.assert_baked(5.0);
        }
    }
}

#[test]
fn an_error_of_a_clear_before_the_maps_go_restores_every_file() {
    for start in STARTS {
        let project = baked(start);
        let before = project.files();
        for step in [
            PublishStep::Pending,
            PublishStep::Scene,
            PublishStep::Manifest,
            PublishStep::Descriptor,
            PublishStep::Bindings,
        ] {
            project.clear(fault(step, FaultKind::Error)).unwrap_err();
            assert_eq!(project.files(), before, "{start:?} {step:?}");
        }
    }
}

#[test]
fn an_error_after_the_record_keeps_the_new_bake() {
    for step in [PublishStep::Delete, PublishStep::Finish] {
        let project = baked(Start::Empty);
        project
            .bake(2.0, fault(step, FaultKind::Error))
            .unwrap_err();
        project.load();
        project.assert_bindings_have_maps();
        project.bake(2.0, options()).unwrap();
        project.assert_baked(2.0);
    }
}

#[test]
fn an_output_that_does_not_fit_the_scene_writes_nothing() {
    let project = TestProject::new(Start::Empty);
    let collected = project.collected("a");
    let held = lock(project.root()).unwrap();
    let before = project.files();
    let region = |instance, lightmap, origin, size| Region {
        instance,
        lightmap,
        origin,
        size,
    };
    let regions = [
        region(9, 0, [0, 0], [1, 1]),
        region(1, 9, [0, 0], [1, 1]),
        region(1, 0, [3, 0], [2, 1]),
        region(1, 0, [u32::MAX, 0], [2, 1]),
        region(1, 0, [0, 0], [0, 1]),
        region(0, 0, [0, 0], [1, 1]),
    ];
    let mut outputs = Vec::new();
    for region in regions {
        let mut bad = output(1.0);
        bad.regions[1] = region;
        outputs.push(bad);
    }
    for value in [f32::NAN, f32::INFINITY, -1.0, 70000.0] {
        let mut bad = output(1.0);
        bad.maps[0].pixels[3][1] = value;
        outputs.push(bad);
    }
    let mut bad = output(1.0);
    bad.maps[0].size = [4, 3];
    outputs.push(bad);
    let mut bad = output(1.0);
    bad.maps = vec![bad.maps[0].clone(); 9];
    outputs.push(bad);
    let mut bad = output(1.0);
    bad.maps.clear();
    outputs.push(bad);
    let mut bad = output(1.0);
    bad.regions.clear();
    outputs.push(bad);
    for (index, bad) in outputs.iter().enumerate() {
        assert!(
            publish(&held, &collected, bad, options()).is_err(),
            "output {index}"
        );
    }
    let mut small = collected.clone();
    small.texel_budget = 15;
    let error = publish(&held, &small, &output(1.0), options()).unwrap_err();
    assert_eq!(error.code(), "lightmap.limit");
    let mut gone = collected.clone();
    gone.input.instances[0].entity = "gone".to_owned();
    let error = publish(&held, &gone, &output(1.0), options()).unwrap_err();
    assert_eq!(error.code(), "lightmap.input");
    assert_eq!(project.files(), before);
}

// Clear.

#[test]
fn a_clear_of_an_untouched_scene_changes_nothing() {
    for start in [Start::Empty, Start::Environment] {
        let project = TestProject::new(start);
        assert!(project.clear(options()).unwrap().is_empty());
        assert_eq!(project.files(), TestProject::new(start).files());
    }
}

#[test]
fn a_clear_works_without_the_maps_and_after_edits_of_the_scene() {
    let project = baked(Start::Supplied);
    for map in project.maps() {
        fs::remove_file(project.root().join(map)).unwrap();
    }
    project.edit(support::SCENE, |scene| {
        // The floor had a supplied binding; the new camera is younger than the bake.
        let entities = scene["entities"].as_array_mut().unwrap();
        entities.remove(1);
        entities.push(json!({"id": "third", "name": "third", "components": {
            "Transform": {"position": [0, 0, 0]}, "Camera3D": {"lighting": {"indirect": "gi"}}}}));
    });
    assert_eq!(project.preflight().unwrap(), Some(BakeState::Incomplete));
    assert!(project.clear(options()).unwrap().is_empty());
    project.load();
    let scene = project.read(support::SCENE);
    let text = scene.to_string();
    assert!(!text.contains("MeshLightmap"));
    let third = &scene["entities"][4]["components"]["Camera3D"];
    assert_eq!(third["lighting"]["indirect"], "gi");
    let supplied = TestProject::new(Start::Supplied).files();
    assert_eq!(project.files()["gi.json"], supplied["gi.json"]);
}

#[test]
fn a_clear_leaves_cameras_that_were_pointed_elsewhere() {
    let project = baked(Start::Empty);
    let environment = TestProject::new(Start::Environment).files();
    project.write("gi.json", &environment["gi.json"]);
    project.write("sky.rgb32f", &environment["sky.rgb32f"]);
    project.edit("project.json", |manifest| {
        let assets = manifest["assets"].as_array_mut().unwrap();
        assets.push(json!({"id": "gi", "kind": "indirect", "path": "gi.json"}));
    });
    for camera in ["camera", "second"] {
        project.edit_entity(camera, |c| {
            c["Camera3D"]["lighting"]["indirect"] = json!("gi");
        });
    }
    // The old asset still lists the maps that a bake into the new one would delete.
    let error = project.bake(2.0, options()).unwrap_err();
    assert_eq!(error.code(), "lightmap.record");
    project.clear(options()).unwrap();
    project.load();
    let scene = project.read(support::SCENE);
    let camera = &scene["entities"][0]["components"]["Camera3D"];
    assert_eq!(camera["lighting"]["indirect"], "gi");
    assert!(
        !project
            .files()
            .contains_key(&TestProject::baked("indirect.json"))
    );
    project.bake(2.0, options()).unwrap();
    project.assert_baked(2.0);
}

#[test]
fn an_asset_that_another_scene_uses_is_not_removed() {
    let project = baked(Start::Empty);
    project.write("scenes/other.json", &project.files()[support::SCENE]);
    project.edit("project.json", |manifest| {
        let assets = manifest["assets"].as_array_mut().unwrap();
        assets.push(json!({"id": "other", "kind": "scene", "path": "scenes/other.json"}));
    });
    let before = project.files();
    let error = project.clear(options()).unwrap_err();
    assert_eq!(error.code(), "lightmap.asset.used");
    assert_eq!(project.files(), before);
}

/// Gives the baked asset another ID in the manifest and in the cameras.
fn rename_asset(project: &TestProject, from: &str, to: &str) {
    project.edit("project.json", |manifest| {
        let assets = manifest["assets"].as_array_mut().unwrap();
        let asset = assets.iter_mut().find(|asset| asset["id"] == from);
        asset.unwrap()["id"] = json!(to);
    });
    for camera in ["camera", "second"] {
        project.edit_entity(camera, |c| {
            c["Camera3D"]["lighting"]["indirect"] = json!(to);
        });
    }
}

#[test]
fn a_renamed_asset_keeps_its_files_and_its_former_state() {
    for start in STARTS {
        for maps_missing in [false, true] {
            let project = baked(start);
            let asset = match start {
                Start::Empty => created_asset(),
                _ => "gi".to_owned(),
            };
            rename_asset(&project, &asset, "renamed");
            if maps_missing {
                for map in project.maps() {
                    fs::remove_file(project.root().join(map)).unwrap();
                }
            } else {
                project.load();
            }
            let before = project.files();
            let error = project.clear(options()).unwrap_err();
            assert_eq!(error.code(), "lightmap.record", "{start:?}: {error}");
            assert!(error.to_string().contains("renamed"), "{error}");
            assert_eq!(project.files(), before, "{start:?}");
            // A bake would record the maps of the first one as the former state.
            for options in [options(), REPLACE] {
                let error = project.bake(2.0, options).unwrap_err();
                assert_eq!(error.code(), "lightmap.record", "{start:?}: {error}");
                assert!(error.to_string().contains("renamed"), "{error}");
                assert_eq!(project.files(), before, "{start:?}");
            }

            // With the old ID both work.
            rename_asset(&project, "renamed", &asset);
            if !maps_missing {
                project.bake(2.0, options()).unwrap();
                project.assert_baked(2.0);
            }
            project.clear(options()).unwrap();
            project.load();
            assert_eq!(project.files(), TestProject::new(start).files());
        }
    }
}

/// Writes the paths of the maps of a descriptor in another spelling.
fn respell_maps(project: &TestProject, descriptor: &str, spelling: usize) {
    project.edit(descriptor, |descriptor| {
        for map in descriptor["lightmaps"].as_array_mut().unwrap() {
            map["path"] = json!(spellings(map["path"].as_str().unwrap())[spelling]);
        }
    });
}

#[test]
fn another_spelling_of_the_maps_does_not_hide_the_baked_asset() {
    for spelling in 0..spellings("").len() {
        // Under a new ID.
        let project = baked(Start::Environment);
        rename_asset(&project, "gi", "renamed");
        respell_maps(&project, "gi.json", spelling);
        let before = project.files();
        let error = project.bake(2.0, REPLACE).unwrap_err();
        assert_eq!(error.code(), "lightmap.record", "{error}");
        assert_eq!(project.files(), before);

        // Beside another asset that would get the same maps, so that none is deleted.
        let project = baked(Start::Environment);
        respell_maps(&project, "gi.json", spelling);
        let other = TestProject::new(Start::Environment).files()["gi.json"].clone();
        project.write("other.json", &other);
        project.edit("project.json", |manifest| {
            let assets = manifest["assets"].as_array_mut().unwrap();
            assets.push(json!({"id": "other", "kind": "indirect", "path": "other.json"}));
        });
        for camera in ["camera", "second"] {
            project.edit_entity(camera, |c| {
                c["Camera3D"]["lighting"]["indirect"] = json!("other");
            });
        }
        let before = project.files();
        let error = project.bake(1.0, REPLACE).unwrap_err();
        assert_eq!(error.code(), "lightmap.record", "{error}");
        assert_eq!(project.files(), before);
    }
}

#[test]
fn a_created_asset_that_was_moved_is_refused() {
    let project = baked(Start::Empty);
    let created = TestProject::baked("indirect.json");
    fs::rename(
        project.root().join(&created),
        project.root().join("moved.json"),
    )
    .unwrap();
    let declare = |path: &str| {
        project.edit("project.json", |manifest| {
            manifest["assets"][1]["path"] = json!(path);
        });
    };
    declare("moved.json");
    project.load();
    refused(&project, "lightmap.record");
    for error in [
        project.bake(2.0, options()).unwrap_err(),
        project.clear(options()).unwrap_err(),
    ] {
        // The message says where the asset belongs and where it is.
        let message = error.to_string();
        assert!(message.contains(&created), "{message}");
        assert!(message.contains("moved.json"), "{message}");
    }

    fs::rename(
        project.root().join("moved.json"),
        project.root().join(&created),
    )
    .unwrap();
    declare(&created);
    project.bake(2.0, options()).unwrap();
    project.clear(options()).unwrap();
    assert_eq!(project.files(), TestProject::new(Start::Empty).files());
}

#[test]
fn a_created_asset_whose_path_is_spelled_in_another_way_can_be_baked_and_cleared() {
    let empty = TestProject::new(Start::Empty).files();
    for path in spellings(&TestProject::baked("indirect.json")) {
        let project = baked(Start::Empty);
        project.edit("project.json", |manifest| {
            manifest["assets"][1]["path"] = json!(path);
        });
        project.load();
        project.clear(options()).unwrap();
        assert_eq!(project.files(), empty, "{path}");

        project.bake(1.0, options()).unwrap();
        project.edit("project.json", |manifest| {
            manifest["assets"][1]["path"] = json!(path);
        });
        project.bake(2.0, options()).unwrap();
        project.load();
        project.clear(options()).unwrap();
        assert_eq!(project.files(), empty, "{path}");
    }
}

#[test]
fn maps_that_a_copied_descriptor_lists_are_not_deleted() {
    for start in STARTS {
        for spelling in 0..spellings("").len() {
            let project = baked(start);
            let descriptor = match start {
                Start::Empty => TestProject::baked("indirect.json"),
                _ => "gi.json".to_owned(),
            };
            project.write("copy.json", &project.files()[&descriptor]);
            project.edit("copy.json", |copy| {
                let path = &mut copy["lightmaps"][1]["path"];
                *path = json!(spellings(path.as_str().unwrap())[spelling]);
            });
            project.edit("project.json", |manifest| {
                let assets = manifest["assets"].as_array_mut().unwrap();
                assets.push(json!({"id": "copy", "kind": "indirect", "path": "copy.json"}));
            });
            project.load();
            // The same maps again: nothing would be deleted.
            project.bake(1.0, options()).unwrap();
            project.assert_baked(1.0);

            refused(&project, "lightmap.record");
            let error = project.clear(options()).unwrap_err();
            assert!(error.to_string().contains("asset copy"), "{error}");
            project.load();

            project.edit("project.json", |manifest| {
                manifest["assets"].as_array_mut().unwrap().pop();
            });
            project.bake(2.0, options()).unwrap();
            project.assert_baked(2.0);
            project.clear(options()).unwrap();
            project.load();
        }
    }
}

#[test]
fn former_maps_that_are_gone_stop_a_clear() {
    let project = baked(Start::Supplied);
    project.edit(&TestProject::baked("bake.json"), |record| {
        record["prior"]["lightmaps"][0]["path"] = json!("gone.rgb32f");
    });
    let before = project.files();
    let error = project.clear(options()).unwrap_err();
    assert_eq!(error.code(), "lightmap.record");
    assert_eq!(project.files(), before);
}

/// Other spellings of a project path that the loader accepts.
fn spellings(path: &str) -> Vec<String> {
    let mut spellings = vec![
        path.to_owned(),
        format!("./{path}"),
        path.replace('/', "//"),
        path.replace('/', "/./"),
    ];
    if cfg!(windows) {
        spellings.push(path.to_uppercase());
        spellings.push(path.replace('/', "\\"));
    }
    spellings
}

#[test]
fn a_former_map_that_a_bake_wrote_too_is_kept_in_every_spelling() {
    let count = spellings("").len();
    for index in 0..count {
        for rebake in [false, true] {
            let project = baked(Start::Supplied);
            let map = project.maps()[0].clone();
            let former = spellings(&map)[index].clone();
            project.edit(&TestProject::baked("bake.json"), |record| {
                record["prior"]["lightmaps"][0] =
                    json!({"size": [4, 2], "path": former, "format": "rgb9e5"});
            });
            if rebake {
                let report = project.bake(2.0, options()).unwrap();
                assert!(report.warnings.is_empty(), "{former}");
                assert!(project.maps().contains(&map), "{former}");
            }
            assert!(project.clear(options()).unwrap().is_empty(), "{former}");
            assert_eq!(project.maps(), [map], "{former}");
            assert_eq!(project.read("gi.json")["lightmaps"][0]["path"], former);
            project.load();
        }
    }
}

// Attacks through project files.

#[test]
fn a_pending_record_that_a_clear_could_not_continue_is_refused() {
    let project = baked(Start::Empty);
    let record = project.read(&TestProject::baked("bake.json"));
    // A clear moves `new` to `abandoned`, which would then hold nine.
    let pending = json!({"old": null, "abandoned": vec![record.clone(); 8], "new": record});
    let path = TestProject::baked("bake.pending.json");
    project.write(&path, pending.to_string().as_bytes());
    refused(&project, "lightmap.record");

    // Eight without a new one is what an interrupted clear leaves.
    project.edit(&path, |pending| pending["new"] = Value::Null);
    project.clear(options()).unwrap();
    assert_eq!(project.files(), TestProject::new(Start::Empty).files());
}

#[test]
fn records_cannot_name_other_files() {
    let victim = "scenes/main.json";
    let names = [
        "../../../scenes/main.json",
        "..\\..\\..\\scenes\\main.json",
        "../../../../outside.json",
        "/etc/passwd",
        "C:/Windows/win.ini",
        "C:outside.json",
        "\\\\server\\share\\lm-0123456789abcdef-0.rgb32f",
        "//server/share/lm-0123456789abcdef-0.rgb32f",
        "\\\\?\\C:\\outside.json",
        "NUL",
        "con.rgb32f",
        "bake.json",
        "indirect.json",
        "lm-0123456789abcdef-0.rgb32f/../bake.json",
        "lm-0123456789abcdef-0.rgb32f:stream",
        "lm-0123456789ABCDEF-0.rgb32f",
        "lm-0123456789abcdef-8.rgb32f",
        "//server/share/lm-0123456789abcdef-0.rgb9e5",
        "../lm-0123456789abcdef-0.rgb9e5",
        "lm-0123456789abcdef-0.rgb9e5/../bake.json",
        "lm-0123456789abcdef-0.rgb9e5:stream",
        "lm-0123456789ABCDEF-0.rgb9e5",
        "lm-0123456789abcdef-8.rgb9e5",
        "lm-0123456789abcdef-0.RGB9E5",
        "lm-0123456789abcdef-0.rgb32f.rgb9e5",
        "lm-0123456789abcdef-0.rgba8",
        "mine.rgb9e5",
        "",
    ];
    for name in names {
        for pending in [false, true] {
            let project = baked(Start::Empty);
            let hash = hash(&project.files()[victim]);
            let finished = TestProject::baked("bake.json");
            let mut record = project.read(&finished);
            record["payloads"][0]["file"] = json!(name);
            record["payloads"][0]["hash"] = json!(hash);
            if pending {
                let pending = json!({"old": null, "abandoned": [record], "new": null});
                let path = TestProject::baked("bake.pending.json");
                project.write(&path, pending.to_string().as_bytes());
            } else {
                project.write(&finished, record.to_string().as_bytes());
            }
            assert_eq!(project.preflight().unwrap_err().code(), "lightmap.record");
            refused(&project, "lightmap.record");
        }
    }
}

#[test]
fn a_file_with_a_map_name_but_other_content_stays() {
    let project = baked(Start::Empty);
    let maps = project.maps();
    project.write(&maps[0], b"mine");
    let warnings = project.clear(options()).unwrap();
    let path = project.root().join(&maps[0]);
    assert_eq!(
        warnings,
        [ToolWarning::FileNotDeleted { path: path.clone() }]
    );
    assert_eq!(fs::read(path).unwrap(), b"mine");
    assert_eq!(project.maps(), maps[..1]);
}

#[test]
fn a_record_cannot_claim_an_asset_that_the_bake_did_not_create() {
    // Another ID than the one that a bake gives.
    let project = baked(Start::Environment);
    project.edit(&TestProject::baked("bake.json"), |record| {
        record["created_asset"] = json!(true);
        record["prior"]["cameras"] = json!({});
    });
    refused(&project, "lightmap.record");

    // The right ID, but the manifest or the descriptor is someone else's.
    let changes: [&dyn Fn(&TestProject); 3] = [
        &|project| {
            let path = TestProject::baked("indirect.json");
            let sky = TestProject::new(Start::Environment).files();
            project.write("sky.rgb32f", &sky["sky.rgb32f"]);
            let environment: Value = serde_json::from_slice(&sky["gi.json"]).unwrap();
            project.edit(&path, |descriptor| {
                descriptor["environments"] = environment["environments"].clone();
                descriptor["global"] = environment["global"].clone();
            });
        },
        &|project| {
            project.write(
                "mine.json",
                &project.files()[&TestProject::baked("indirect.json")],
            );
            project.edit("project.json", |manifest| {
                manifest["assets"][1]["path"] = json!("mine.json");
            });
        },
        &|project| {
            project.edit("project.json", |manifest| {
                manifest["assets"][1]["kind"] = json!("lut");
            });
        },
    ];
    for (index, change) in changes.iter().enumerate() {
        let project = baked(Start::Empty);
        change(&project);
        let before = project.files();
        let error = project.clear(options()).unwrap_err();
        assert_eq!(error.code(), "lightmap.record", "change {index}: {error}");
        assert_eq!(project.files(), before);
    }
}

#[test]
fn a_record_cannot_restore_invalid_values() {
    let changes: [&dyn Fn(&mut Value); 10] = [
        &|record| record["version"] = json!(2),
        &|record| record["scene"] = json!("scenes/other.json"),
        &|record| record["extra"] = json!(1),
        &|record| record["prior"]["bindings"]["floor"] = json!({"lightmap": 99}),
        &|record| record["prior"]["bindings"]["floor"] = json!("text"),
        &|record| record["prior"]["cameras"]["camera"] = json!("panel"),
        &|record| record["prior"]["lightmaps"][0]["path"] = json!("../outside.json"),
        &|record| record["prior"]["lightmaps"] = json!("text"),
        &|record| record["cameras"]["camera"] = json!("panel"),
        &|record| record["payloads"][0]["size"] = json!([4_000_000_000_u32, 4_000_000_000_u32]),
    ];
    for change in changes {
        let project = baked(Start::Supplied);
        project.edit(&TestProject::baked("bake.json"), change);
        refused(&project, "lightmap.record");
    }
    let project = baked(Start::Supplied);
    project.write(&TestProject::baked("bake.json"), b"{");
    refused(&project, "lightmap.record");
}

#[test]
fn a_record_cannot_change_the_maps_of_an_asset_it_did_not_bake() {
    let project = baked(Start::Environment);
    let mut supplied = project.read("gi.json");
    supplied["lightmaps"] = json!([{"size": [1, 1], "path": "sky.rgb32f"}]);
    project.write("victim.json", supplied.to_string().as_bytes());
    project.edit("project.json", |manifest| {
        let assets = manifest["assets"].as_array_mut().unwrap();
        assets.push(json!({"id": "victim", "kind": "indirect", "path": "victim.json"}));
    });
    project.edit(&TestProject::baked("bake.json"), |record| {
        record["asset"] = json!("victim");
        record["cameras"] = json!({"camera": "victim", "second": "victim"});
        record["prior"]["cameras"] = json!({"camera": "victim"});
    });
    let before = project.files();
    let error = project.clear(options()).unwrap_err();
    assert_eq!(error.code(), "lightmap.supplied");
    assert_eq!(project.files(), before);
}

#[test]
fn a_descriptor_outside_the_project_or_of_another_kind_is_never_written() {
    let paths = [
        "../outside.json",
        "scenes/../../outside.json",
        "/etc/passwd",
        "C:/Windows/win.ini",
        "\\\\server\\share\\gi.json",
        "NUL",
        "project.json",
        "scenes/main.json",
        "panel.json",
        "missing.json",
    ];
    for path in paths {
        let project = TestProject::new(Start::Environment);
        let collected = project.collected("a");
        project.edit("project.json", |manifest| {
            manifest["assets"][1]["path"] = json!(path);
        });
        let mut collected_again = collected;
        collected_again.manifest.hash = hash(&project.files()["project.json"]);
        let before = project.files();
        assert!(project.preflight().is_err(), "{path}");
        let held = lock(project.root()).unwrap();
        publish(&held, &collected_again, &output(1.0), options()).unwrap_err();
        drop(held);
        project.clear(options()).unwrap_err();
        assert_eq!(project.files(), before, "{path}");
        let outside = fs::read(project.outside().join("outside.json")).unwrap();
        assert_eq!(outside, b"outside");
    }
}

#[test]
fn a_scene_outside_the_project_is_never_read() {
    let project = TestProject::new(Start::Empty);
    for scene in [
        "../outside.json",
        "/etc/passwd",
        "\\\\server\\share\\a.json",
    ] {
        assert!(preflight(&project.manifest(), Some(Path::new(scene))).is_err());
        project.edit("project.json", |manifest| {
            manifest["startup_scene"] = json!(scene);
        });
        assert!(project.preflight().is_err(), "{scene}");
        project.clear(options()).unwrap_err();
    }
}

#[test]
fn a_file_at_the_place_of_the_new_descriptor_is_not_replaced() {
    let project = TestProject::new(Start::Empty);
    let path = TestProject::baked("indirect.json");
    fs::create_dir_all(project.root().join(&path).parent().unwrap()).unwrap();
    project.write(&path, b"mine");
    let before = project.files();
    let error = project.bake(1.0, REPLACE).unwrap_err();
    assert_eq!(error.code(), "lightmap.record");
    assert_eq!(project.files(), before);

    // The same for the ID in the manifest.
    let project = TestProject::new(Start::Empty);
    let mut collected = project.collected("a");
    project.edit("project.json", |manifest| {
        manifest["assets"][0]["id"] = json!(created_asset());
    });
    let before = project.files();
    collected.manifest.hash = hash(&before["project.json"]);
    let held = lock(project.root()).unwrap();
    let error = publish(&held, &collected, &output(1.0), REPLACE).unwrap_err();
    assert_eq!(error.code(), "lightmap.record");
    assert_eq!(project.files(), before);
}

/// Makes a directory link. Windows creates junctions without any privilege.
fn link_directory(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        // `mklink` does not know verbatim paths.
        let plain = |path: &Path| {
            path.to_str()
                .unwrap()
                .replace("\\\\?\\", "")
                .replace('/', "\\")
        };
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &plain(link), &plain(target)])
            .status()
            .unwrap();
        assert!(status.success());
    }
}

#[test]
fn a_linked_output_directory_is_refused() {
    // A first bake must not write through a link.
    for link in [
        "assets",
        "assets/lightmaps",
        TestProject::baked("").as_str(),
    ] {
        let project = TestProject::new(Start::Empty);
        let elsewhere = project.outside().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let link = project.root().join(link.trim_end_matches('/'));
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        link_directory(&elsewhere, &link);
        let error = project.bake(1.0, options()).unwrap_err();
        assert_eq!(error.code(), "lightmap.path");
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        project.load();
    }

    // A clear must not delete through one, not even files with the right names and content.
    let project = baked(Start::Empty);
    let lightmaps = project.root().join("assets").join("lightmaps");
    let elsewhere = project.outside().join("elsewhere");
    fs::rename(&lightmaps, &elsewhere).unwrap();
    link_directory(&elsewhere, &lightmaps);
    let before = project.files();
    let error = project.clear(options()).unwrap_err();
    assert_eq!(error.code(), "lightmap.path");
    assert_eq!(project.files(), before);
}

#[cfg(unix)]
#[test]
fn linked_maps_and_records_are_left_alone() {
    let project = baked(Start::Empty);
    let map = project.root().join(&project.maps()[0]);
    let target = project.outside().join("map");
    fs::rename(&map, &target).unwrap();
    std::os::unix::fs::symlink(&target, &map).unwrap();
    assert_eq!(project.preflight().unwrap(), Some(BakeState::Incomplete));
    let warnings = project.clear(options()).unwrap();
    assert_eq!(
        warnings,
        [ToolWarning::FileNotDeleted { path: map.clone() }]
    );
    assert!(target.exists() && map.is_symlink());

    let project = baked(Start::Empty);
    let record = project.root().join(TestProject::baked("bake.json"));
    let target = project.outside().join("record");
    fs::rename(&record, &target).unwrap();
    std::os::unix::fs::symlink(&target, &record).unwrap();
    refused(&project, "lightmap.path");
}
