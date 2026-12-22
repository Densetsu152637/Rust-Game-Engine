//! Every combination of records, project files and asset ID that an interrupted bake, a change of
//! the branch or an edit by hand can leave (`docs/decisions/lightmap-baker.md`, Decision 5).
//!
//! A refused action changes nothing. An allowed one is stopped at the most delicate step, repeated,
//! and must then leave no map that no record lists and the original state after a clear.
#![cfg(feature = "lightmap")]

#[path = "support/lightmap.rs"]
mod support;

use engine_tooling::lightmap::{PublishOptions, PublishStep};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use support::{SCENE, Start, TestProject, crash, created_asset};

const RECORD: &str = "lightmap.record";
const SUPPLIED: &str = "lightmap.supplied";

/// What `bake.pending.json` holds. The bakes have the shades 1, 2 and 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    None,
    /// A clear of bake 1.
    Old,
    /// Bake 2 over bake 1.
    New,
    /// Bake 3 after an interrupted bake 2 over bake 1.
    Abandoned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Finished {
    None,
    /// Bake 1.
    Same,
    /// Bake 4, which nothing else knows.
    Different,
}

/// How far the descriptor and the scene of the last bake were written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Files {
    Before,
    /// The descriptor and the manifest, but not the scene.
    Between,
    After,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Id {
    Same,
    Renamed,
    /// Taken out of the manifest and of the cameras.
    Removed,
}

#[derive(Clone, Copy, Debug)]
struct Case {
    start: Start,
    pending: Pending,
    finished: Finished,
    files: Files,
    id: Id,
}

impl Case {
    fn has_record(self) -> bool {
        self.pending != Pending::None || self.finished != Finished::None
    }

    /// The shade of the bake whose files are in the project.
    fn last(self) -> usize {
        match self.pending {
            Pending::None | Pending::Old => 1,
            Pending::New => 2,
            Pending::Abandoned => 3,
        }
    }

    /// Whether a record lists the maps of the last bake.
    fn is_owned(self) -> bool {
        self.pending != Pending::None || self.finished == Finished::Same
    }

    /// The error codes of a bake and of a clear; `None` when the action is allowed.
    fn expected(self) -> [Option<&'static str>; 2] {
        let supplied = self.start == Start::Supplied;
        let baked = self.files != Files::Before;
        if !self.has_record() {
            // Nobody knows the maps and bindings, not even those of a bake.
            let listed = baked && self.id != Id::Removed;
            let unknown = supplied || listed || self.files == Files::After;
            return [unknown.then_some(SUPPLIED); 2];
        }
        match self.id {
            Id::Same if baked && !self.is_owned() => [Some(SUPPLIED); 2],
            Id::Same => [None; 2],
            Id::Renamed if baked && self.is_owned() => [Some(RECORD); 2],
            // The maps have no owner. A clear removes the other bake and does not touch them.
            Id::Renamed if baked => [Some(SUPPLIED), supplied.then_some(RECORD)],
            // The former maps are those of an asset that is gone.
            Id::Renamed | Id::Removed => [supplied.then_some(RECORD); 2],
        }
    }
}

/// The files of the project after its first bake, for the shades 1 to 4.
struct Bakes(Vec<BTreeMap<String, Vec<u8>>>);

impl Bakes {
    fn new(start: Start) -> Self {
        let bakes = [1.0, 2.0, 3.0, 4.0].map(|shade| {
            let project = TestProject::new(start);
            let options = PublishOptions {
                replace_supplied: start == Start::Supplied,
                ..PublishOptions::default()
            };
            project.bake(shade, options).unwrap();
            project.files()
        });
        Self(bakes.into())
    }

    fn files(&self, shade: usize) -> &BTreeMap<String, Vec<u8>> {
        &self.0[shade - 1]
    }

    fn record(&self, shade: usize) -> Value {
        let bytes = &self.files(shade)[&TestProject::baked("bake.json")];
        serde_json::from_slice(bytes).unwrap()
    }

    fn write_maps(&self, project: &TestProject, shade: usize) {
        for (path, bytes) in self.files(shade) {
            if path.starts_with(&TestProject::baked("lm-")) {
                project.write(path, bytes);
            }
        }
    }

    fn project(&self, case: Case) -> TestProject {
        let project = TestProject::new(case.start);
        fs::create_dir_all(project.root().join(TestProject::baked(""))).unwrap();
        let pending = match case.pending {
            Pending::None => None,
            Pending::Old => Some((vec![1], json!([]), Value::Null)),
            Pending::New => Some((vec![1, 2], json!([]), self.record(2))),
            Pending::Abandoned => Some((vec![1, 2, 3], json!([self.record(2)]), self.record(3))),
        };
        if let Some((shades, abandoned, new)) = pending {
            for shade in shades {
                self.write_maps(&project, shade);
            }
            let pending = json!({"old": self.record(1), "abandoned": abandoned, "new": new});
            let path = TestProject::baked("bake.pending.json");
            project.write(&path, pending.to_string().as_bytes());
        }
        let finished = match case.finished {
            Finished::None => None,
            Finished::Same => Some(1),
            Finished::Different => Some(4),
        };
        if let Some(shade) = finished {
            self.write_maps(&project, shade);
            let path = TestProject::baked("bake.json");
            project.write(&path, &self.files(shade)[&path]);
        }
        if case.files != Files::Before {
            let last = self.files(case.last());
            let descriptor = match case.start {
                Start::Empty => TestProject::baked("indirect.json"),
                _ => "gi.json".to_owned(),
            };
            project.write(&descriptor, &last[&descriptor]);
            project.write("project.json", &last["project.json"]);
            if case.files == Files::After {
                project.write(SCENE, &last[SCENE]);
            }
            if case.id != Id::Removed {
                self.write_maps(&project, case.last());
            }
        }
        change_id(&project, case);
        project
    }
}

/// Renames or removes the baked asset, where the project has it.
fn change_id(project: &TestProject, case: Case) {
    let asset = match case.start {
        Start::Empty => created_asset(),
        _ => "gi".to_owned(),
    };
    if case.id == Id::Same {
        return;
    }
    project.edit("project.json", |manifest| {
        let assets = manifest["assets"].as_array_mut().unwrap();
        if case.id == Id::Removed {
            assets.retain(|found| found["id"] != asset.as_str());
        }
        for found in assets
            .iter_mut()
            .filter(|found| found["id"] == asset.as_str())
        {
            found["id"] = json!("renamed");
        }
    });
    for camera in ["camera", "second"] {
        project.edit_entity(camera, |components| {
            let camera = components["Camera3D"].as_object_mut().unwrap();
            let named = camera.get("lighting").map(|found| &found["indirect"]);
            if named != Some(&json!(asset)) {
                return;
            }
            if case.id == Id::Removed {
                camera.remove("lighting");
            } else {
                camera["lighting"]["indirect"] = json!("renamed");
            }
        });
    }
}

/// The files with JSON as values, because an edit by hand may order the keys in another way.
fn content(project: &TestProject, case: Case) -> BTreeMap<String, Value> {
    let mut files = project.files();
    if case.id == Id::Removed {
        // No tool reads or writes the file of an asset that is not declared.
        files.remove("gi.json");
    }
    let parse = |(path, bytes): (String, Vec<u8>)| {
        let value = if path.ends_with(".json") {
            serde_json::from_slice(&bytes).unwrap()
        } else {
            json!(bytes)
        };
        (path, value)
    };
    files.into_iter().map(parse).collect()
}

fn check(bakes: &Bakes, case: Case) {
    println!("{case:?}");
    let options = PublishOptions::default();
    let original = TestProject::new(case.start);
    change_id(&original, case);
    let original = content(&original, case);
    let [bake, clear] = case.expected();

    let project = bakes.project(case);
    if let Some(code) = bake {
        let before = project.files();
        assert_eq!(project.bake(5.0, options).unwrap_err().code(), code);
        assert_eq!(project.files(), before);
    } else {
        // The new record is written, but the maps of the older ones are still there.
        let error = project.bake(5.0, crash(PublishStep::Record)).unwrap_err();
        assert_eq!(error.code(), "lightmap.fault", "{error}");
        project.load();
        project.assert_bindings_have_maps();
        project.bake(6.0, options).unwrap();
        project.assert_baked(6.0);
        project.clear(options).unwrap();
        project.load();
        assert_eq!(content(&project, case), original);
    }

    let project = bakes.project(case);
    if let Some(code) = clear {
        let before = project.files();
        assert_eq!(project.clear(options).unwrap_err().code(), code);
        assert_eq!(project.files(), before);
        return;
    }
    if case.has_record() {
        let error = project.clear(crash(PublishStep::Record)).unwrap_err();
        assert_eq!(error.code(), "lightmap.fault", "{error}");
        project.load();
    }
    project.clear(options).unwrap();
    project.load();
    if bake.is_none() {
        assert_eq!(content(&project, case), original);
    }
    // Where only the bake is refused, the maps that had no owner before stay in their asset.
    assert!(
        !project
            .root()
            .join(TestProject::baked("bake.json"))
            .exists()
    );
}

fn check_all(start: Start) {
    let bakes = Bakes::new(start);
    for pending in [
        Pending::None,
        Pending::Old,
        Pending::New,
        Pending::Abandoned,
    ] {
        for finished in [Finished::None, Finished::Same, Finished::Different] {
            for files in [Files::Before, Files::Between, Files::After] {
                for id in [Id::Same, Id::Renamed, Id::Removed] {
                    let case = Case {
                        start,
                        pending,
                        finished,
                        files,
                        id,
                    };
                    // A created asset that no record lists is refused in
                    // `a_file_at_the_place_of_the_new_descriptor_is_not_replaced`.
                    if start != Start::Empty || case.is_owned() {
                        check(&bakes, case);
                    }
                }
            }
        }
    }
}

// One test each, so that they run at the same time.
#[test]
fn every_state_of_a_created_asset_is_refused_or_repaired() {
    check_all(Start::Empty);
}

#[test]
fn every_state_of_an_asset_without_maps_is_refused_or_repaired() {
    check_all(Start::Environment);
}

#[test]
fn every_state_of_an_asset_with_supplied_maps_is_refused_or_repaired() {
    check_all(Start::Supplied);
}

#[test]
fn two_ids_of_one_descriptor_are_restored_once() {
    let alias = |project: &TestProject| {
        project.edit("project.json", |manifest| {
            let assets = manifest["assets"].as_array_mut().unwrap();
            assets.push(json!({"id": "alias", "kind": "indirect", "path": "gi.json"}));
        });
        project.edit_entity("camera", |c| {
            c["Camera3D"]["lighting"]["indirect"] = json!("alias");
        });
    };
    let project = TestProject::new(Start::Supplied);
    let options = PublishOptions {
        replace_supplied: true,
        ..crash(PublishStep::Payloads)
    };
    project.bake(1.0, options).unwrap_err();
    alias(&project);
    let error = project
        .bake(2.0, crash(PublishStep::Descriptor))
        .unwrap_err();
    assert_eq!(error.code(), "lightmap.fault", "{error}");
    // Such a project does not load, but a clear works on the files alone.
    project.clear(PublishOptions::default()).unwrap();
    let original = TestProject::new(Start::Supplied);
    alias(&original);
    assert_eq!(project.files(), original.files());
}
