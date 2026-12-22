//! A small project on disk, with the collected scene and the bake output built by hand.
#![allow(dead_code, reason = "each test file uses a part of it")]

use engine_lightmap::{
    BakeInput, BakeInstance, BakeMaterial, BakeOutput, BakeSettings, BakeStats, LightmapImage,
    Region, Sky,
};
use engine_project::indirect::encode_rgb9e5;
use engine_tooling::lightmap::{
    BakeState, BakeTarget, CollectedScene, FaultKind, PublishOptions, PublishReport, PublishStep,
    Result, SourceFile, ToolWarning, clear, lock, preflight, publish, state,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const SCENE: &str = "scenes/main.json";

pub fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// The name of the scene in asset IDs and directories, computed apart from the code under test.
pub fn key() -> String {
    format!("main-level-{}", &hash(SCENE.as_bytes())[..8])
}

pub fn created_asset() -> String {
    format!("lightmaps-{}", key())
}

pub fn crash(step: PublishStep) -> PublishOptions {
    fault(step, FaultKind::Crash)
}

pub fn fault(step: PublishStep, kind: FaultKind) -> PublishOptions {
    PublishOptions {
        fault: Some((step, kind)),
        ..PublishOptions::default()
    }
}

/// What the scene has before its first bake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// No camera names an asset.
    Empty,
    /// One of the two cameras names `gi`, which has an environment.
    Environment,
    /// Like `Environment`, with maps and bindings from another tool.
    Supplied,
}

pub const STARTS: [Start; 3] = [Start::Empty, Start::Environment, Start::Supplied];

pub struct TestProject {
    directory: tempfile::TempDir,
    root: PathBuf,
}

fn mesh() -> Value {
    let vertex = |x: f32, y: f32| json!({"position": [x, y, 0.0], "uv": [0.0, 0.0], "color": [1.0, 1.0, 1.0, 1.0]});
    json!({
        "vertices": [vertex(-0.5, -0.5), vertex(0.5, -0.5), vertex(0.5, 0.5), vertex(-0.5, 0.5)],
        "normals": [[0, 0, 1], [0, 0, 1], [0, 0, 1], [0, 0, 1]],
        "uv2": [[0, 1], [1, 1], [1, 0], [0, 0]],
        "indices": [0, 1, 2, 0, 2, 3]
    })
}

fn pretty(value: &Value) -> String {
    format!("{value:#}\n")
}

impl TestProject {
    pub fn new(start: Start) -> Self {
        let directory = tempfile::tempdir().unwrap();
        // The project is one level down, so that attacks have something outside to aim at.
        let root = directory.path().join("project");
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::write(directory.path().join("outside.json"), "outside").unwrap();
        let root = fs::canonicalize(root).unwrap();
        let project = Self { directory, root };
        let mut assets = vec![json!({"id": "panel", "kind": "mesh", "path": "panel.json"})];
        let mut camera = json!({"active": true});
        let mut floor =
            json!({"Transform": {"position": [0, 0, 0]}, "MeshRenderer": {"mesh": "panel"}});
        let wall = floor.clone();
        if start != Start::Empty {
            assets.push(json!({"id": "gi", "kind": "indirect", "path": "gi.json"}));
            camera["lighting"] = json!({"indirect": "gi"});
            let mut descriptor = json!({
                "version": 1,
                "environments": [{"edge": 1, "diffuse": vec![[0.5, 0.5, 0.5]; 9],
                    "mips": [vec!["sky.rgb32f"; 6]]}],
                "global": {"environment": 0, "rotation": [0, 0, 0, 1], "intensity": 1.0}
            });
            if start == Start::Supplied {
                descriptor["lightmaps"] = json!([
                    {"size": [1, 1], "path": "sky.rgb32f"}, {"size": [1, 1], "path": "sky.rgb32f"},
                    {"size": [1, 1], "path": "sky.rgb32f"}]);
                // A bake has only two maps, so the third is there only with the former descriptor.
                floor["MeshLightmap"] = json!({"lightmap": 2, "scale": [0.5, 1.0]});
            }
            project.write("sky.rgb32f", &0.5_f32.to_le_bytes().repeat(3));
            project.write("gi.json", pretty(&descriptor).as_bytes());
        }
        project.write("panel.json", mesh().to_string().as_bytes());
        let entity =
            |id: &str, components: Value| json!({"id": id, "name": id, "components": components});
        let scene = json!({"schema": 1, "scene_id": "Main Level", "entities": [
            entity("camera", json!({"Transform": {"position": [0, 0, 0]}, "Camera3D": camera})),
            entity("floor", floor),
            entity("second", json!({"Transform": {"position": [0, 0, 0]}, "Camera3D": {"active": false}})),
            entity("wall", wall.clone()),
            entity("crate", wall),
        ]});
        project.write(SCENE, pretty(&scene).as_bytes());
        let manifest = json!({"schema": 1, "name": "baked", "startup_scene": SCENE,
            "assets": assets});
        project.write("project.json", pretty(&manifest).as_bytes());
        project.load();
        project
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn outside(&self) -> &Path {
        self.directory.path()
    }

    pub fn manifest(&self) -> PathBuf {
        self.root.join("project.json")
    }

    pub fn write(&self, path: &str, bytes: &[u8]) {
        fs::write(self.root.join(path), bytes).unwrap();
    }

    pub fn read(&self, path: &str) -> Value {
        serde_json::from_slice(&fs::read(self.root.join(path)).unwrap()).unwrap()
    }

    pub fn edit(&self, path: &str, edit: impl FnOnce(&mut Value)) {
        let mut value = self.read(path);
        edit(&mut value);
        self.write(path, pretty(&value).as_bytes());
    }

    /// Edits the components of an entity of the scene.
    pub fn edit_entity(&self, id: &str, edit: impl FnOnce(&mut Value)) {
        self.edit(SCENE, |scene| {
            let entities = scene["entities"].as_array_mut().unwrap();
            let entity = entities.iter_mut().find(|e| e["id"] == id).unwrap();
            edit(&mut entity["components"]);
        });
    }

    /// Project-relative path of a file in the lightmap directory of the scene.
    pub fn baked(file: &str) -> String {
        format!("assets/lightmaps/{}/{file}", key())
    }

    /// Every file but the lock with its content.
    pub fn files(&self) -> BTreeMap<String, Vec<u8>> {
        fn visit(root: &Path, directory: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                // Windows does not let anyone read a locked file.
                if path.ends_with(".lightmap-bake.lock") {
                    continue;
                }
                if path.is_dir() {
                    visit(root, &path, files);
                    continue;
                }
                let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                files.insert(name.replace('\\', "/"), fs::read(&path).unwrap());
            }
        }
        let mut files = BTreeMap::new();
        visit(&self.root, &self.root, &mut files);
        files
    }

    /// The names of the map files on disk.
    pub fn maps(&self) -> Vec<String> {
        let prefix = Self::baked("lm-");
        let files = self.files().into_keys();
        files.filter(|file| file.starts_with(&prefix)).collect()
    }

    pub fn load(&self) {
        engine_project::Project::load(self.manifest()).unwrap();
    }

    fn source(&self, path: &str) -> SourceFile {
        let path = self.root.join(path);
        SourceFile {
            hash: hash(&fs::read(&path).unwrap()),
            path,
        }
    }

    /// What `collect` returns for the scene as it is now.
    pub fn collected(&self, input_hash: &str) -> CollectedScene {
        let scene = self.read(SCENE);
        let cameras = scene["entities"].as_array().unwrap().iter();
        let cameras = cameras.filter(|e| e["components"].get("Camera3D").is_some());
        let asset = |e: &Value| {
            let asset = &e["components"]["Camera3D"]["lighting"]["indirect"];
            asset.as_str().map(str::to_owned)
        };
        let own = created_asset();
        let named = cameras.clone().find_map(asset);
        let wanted = named.as_deref().unwrap_or(&own);
        let manifest = self.read("project.json");
        let mut assets = manifest["assets"].as_array().unwrap().iter();
        // An interrupted bake can have declared its asset before any camera names it.
        let target = match assets.find(|found| found["id"] == wanted) {
            Some(found) => BakeTarget::Existing {
                asset: wanted.to_owned(),
                descriptor: self.source(found["path"].as_str().unwrap()),
            },
            None => BakeTarget::New {
                path: Self::baked("indirect.json").into(),
                asset: own,
            },
        };
        let unset = cameras.filter(|e| asset(e).is_none());
        CollectedScene {
            input: BakeInput {
                meshes: Vec::new(),
                textures: Vec::new(),
                instances: ["floor", "wall"].map(instance).to_vec(),
                lights: Vec::new(),
                sky: Sky::None,
            },
            settings: BakeSettings::default(),
            input_hash: input_hash.to_owned(),
            scene: self.source(SCENE),
            manifest: self.source("project.json"),
            target,
            cameras_to_set: unset
                .map(|e| e["id"].as_str().unwrap().to_owned())
                .collect(),
            exposure: 0.1,
            texel_budget: 1024,
            warnings: Vec::new(),
        }
    }

    /// Bakes maps of one brightness; the input hash is `bake <shade>`.
    pub fn bake(&self, shade: f32, options: PublishOptions) -> Result<PublishReport> {
        let collected = self.collected(&format!("bake {shade}"));
        let lock = lock(&self.root).unwrap();
        publish(&lock, &collected, &output(shade), options)
    }

    /// Bakes like [`Self::bake`] and turns the result into what a version before RGB9E5 left: maps
    /// in RGB32F, named after their content, and no format in the descriptor.
    pub fn bake_rgb32f(&self, shade: f32, options: PublishOptions) {
        let baked = self.bake(shade, options).unwrap().record;
        let mut entries = Vec::new();
        let mut payloads = Vec::new();
        for (index, map) in baked.payloads.iter().enumerate() {
            fs::remove_file(self.root.join(Self::baked(&map.file))).unwrap();
            let bytes = map_shade(shade, index).to_le_bytes().repeat(4 * 2 * 3);
            let hash = hash(&bytes);
            let file = format!("lm-{}-{index}.rgb32f", &hash[..16]);
            self.write(&Self::baked(&file), &bytes);
            entries.push(json!({"size": map.size, "path": Self::baked(&file)}));
            payloads.push(json!({"file": file, "size": map.size, "hash": hash}));
        }
        self.edit(&Self::baked("bake.json"), |record| {
            record["payloads"] = json!(payloads);
        });
        let manifest = self.read("project.json");
        let mut assets = manifest["assets"].as_array().unwrap().iter();
        let asset = assets.find(|asset| asset["id"] == baked.asset).unwrap();
        self.edit(asset["path"].as_str().unwrap(), |descriptor| {
            descriptor["lightmaps"] = json!(entries);
        });
    }

    pub fn clear(&self, options: PublishOptions) -> Result<Vec<ToolWarning>> {
        let lock = lock(&self.root).unwrap();
        clear(&lock, &self.manifest(), None, options)
    }

    /// The state for the inputs of [`Self::bake`] with `shade`.
    pub fn state(&self, shade: f32) -> BakeState {
        state(&self.collected(&format!("bake {shade}"))).unwrap()
    }

    pub fn preflight(&self) -> Result<Option<BakeState>> {
        preflight(&self.manifest(), None)
    }

    /// Checks that the bake of `shade` is complete: fresh, loadable, and no other map on disk.
    pub fn assert_baked(&self, shade: f32) {
        self.load();
        assert_eq!(self.preflight().unwrap(), None);
        assert_eq!(self.state(shade), BakeState::Fresh);
        let record = self.read(&Self::baked("bake.json"));
        let payloads = record["payloads"].as_array().unwrap().iter();
        let listed: Vec<String> = payloads
            .map(|payload| Self::baked(payload["file"].as_str().unwrap()))
            .collect();
        let mut sorted = listed.clone();
        sorted.sort();
        assert_eq!(self.maps(), sorted);
        for (index, file) in listed.iter().enumerate() {
            let bytes = fs::read(self.root.join(file)).unwrap();
            assert_eq!(bytes, texels(map_shade(shade, index)));
        }
        assert!(!self.root.join(Self::baked("bake.pending.json")).exists());
        self.assert_bindings_have_maps();
    }

    /// Every binding names a map of the asset of every camera that has one.
    pub fn assert_bindings_have_maps(&self) {
        let scene = self.read(SCENE);
        let manifest = self.read("project.json");
        let entities = scene["entities"].as_array().unwrap();
        let assets = manifest["assets"].as_array().unwrap();
        for entity in entities {
            let binding = &entity["components"]["MeshLightmap"];
            if binding.is_null() {
                continue;
            }
            for camera in entities {
                let asset = &camera["components"]["Camera3D"]["lighting"]["indirect"];
                if asset.is_null() {
                    continue;
                }
                let asset = assets.iter().find(|found| found["id"] == *asset).unwrap();
                let descriptor = self.read(asset["path"].as_str().unwrap());
                let maps = descriptor["lightmaps"].as_array().unwrap();
                let index = binding["lightmap"].as_u64().unwrap() as usize;
                assert!(index < maps.len(), "{} has no map", entity["id"]);
            }
        }
    }
}

fn instance(entity: &str) -> BakeInstance {
    BakeInstance {
        entity: entity.to_owned(),
        mesh: 0,
        world_from_local: [[0.0; 4]; 4],
        material: BakeMaterial {
            tint: [1.0; 3],
            base_color: None,
            metallic: 0.0,
            metallic_roughness: None,
            unlit: false,
            cast_shadows: true,
        },
        receiver: None,
    }
}

fn map_shade(shade: f32, index: usize) -> f32 {
    shade + index as f32 * 100.0
}

/// The bytes of a 4 x 2 map of one brightness.
fn texels(shade: f32) -> Vec<u8> {
    let word = encode_rgb9e5([shade; 3]).unwrap();
    word.to_le_bytes().repeat(4 * 2)
}

/// Two maps of 4 x 2 texels: the floor in the right half of the first, the wall in the second.
pub fn output(shade: f32) -> BakeOutput {
    let map = |index| LightmapImage {
        size: [4, 2],
        pixels: vec![[map_shade(shade, index); 3]; 8],
    };
    let region = |instance, lightmap, origin| Region {
        instance,
        lightmap,
        origin,
        size: [2, 2],
    };
    BakeOutput {
        maps: vec![map(0), map(1)],
        regions: vec![region(0, 0, [2, 0]), region(1, 1, [0, 0])],
        stats: BakeStats {
            noise: 0.0125,
            ..BakeStats::default()
        },
        warnings: Vec::new(),
    }
}
