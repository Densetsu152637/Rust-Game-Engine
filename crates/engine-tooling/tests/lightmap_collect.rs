//! Collecting a project scene into a bake input: units, refusals, warnings and the input hash.
#![cfg(feature = "lightmap")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_lightmap::{BakeLightShape, BakeSettings, BakeSide, LightmapError, Sky, SkyMode};
use engine_tooling::lightmap::{
    BakeTarget, CollectRequest, CollectedScene, LightmapToolError, ToolWarning, collect,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::f32::consts::PI;
use std::fs;
use std::path::PathBuf;

/// A project whose parts a test edits before it is written to disk and collected.
struct Fixture {
    dir: tempfile::TempDir,
    assets: Vec<Value>,
    entities: Vec<Value>,
    files: BTreeMap<String, Vec<u8>>,
    quad: Value,
    request: CollectRequest,
}

/// A static floor below a moved parent, a static sun and lamp, a dynamic crate and one camera.
fn fixture() -> Fixture {
    let entities = json!([
        {"id": "cam", "name": "cam", "components": {
            "Transform": {"position": [0, 0, 5]},
            "Camera3D": {"lighting": {"exposure": 0.5, "ambient": 0.25}}}},
        {"id": "crate", "name": "crate", "components": {
            "Transform": {"position": [1, 1, 1]}, "MeshRenderer": {"mesh": "quad"}}},
        {"id": "floor", "name": "floor", "parent": "room", "components": {
            "Transform": {"position": [0, 1, 0]},
            "MeshRenderer": {"mesh": "quad", "texture": "blue"},
            "MeshMaterial": {"texture": "red", "tint": [0.5, 0.25, 1.0, 1.0], "metallic": 0.75},
            "LightmapStatic": {"density": 2.0, "side": "back"}}},
        {"id": "lamp", "name": "lamp", "components": {
            "Transform": {"position": [0, 3, 0]},
            "PointLight": {"lumens": 400.0 * PI, "range": 6.0, "shadows": {"enabled": true}},
            "LightmapStatic": {}}},
        {"id": "room", "name": "room", "components": {"Transform": {"position": [10, 0, 0]}}},
        {"id": "sun", "name": "sun", "components": {
            "DirectionalLight": {"lux": 8.0}, "LightmapStatic": {}}},
    ]);
    let vertex = |x: f32, z: f32| json!({"position": [x, 0.0, z], "uv": [x, z], "color": [1.0, 1.0, 1.0, 1.0]});
    let mut fixture = Fixture {
        dir: tempfile::tempdir().unwrap(),
        assets: vec![json!({"id": "quad", "kind": "mesh", "path": "quad.json"})],
        entities: entities.as_array().unwrap().clone(),
        files: BTreeMap::new(),
        quad: json!({
            "normals": vec![[0.0, 1.0, 0.0]; 4],
            "uv2": [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
            "vertices": [vertex(0.0, 0.0), vertex(1.0, 0.0), vertex(0.0, 1.0), vertex(1.0, 1.0)],
            "indices": [0, 2, 1, 1, 2, 3],
        }),
        request: CollectRequest::default(),
    };
    fixture.asset("red", "texture", b"P3\n1 1\n255\n255 0 0\n");
    fixture.asset("blue", "texture", b"P3\n1 1\n255\n0 0 255\n");
    fixture
}

impl Fixture {
    fn asset(&mut self, id: &str, kind: &str, bytes: &[u8]) {
        let path = format!("{id}.{kind}");
        self.assets
            .push(json!({"id": id, "kind": kind, "path": path}));
        self.files.insert(path, bytes.to_vec());
    }
    /// The components of an entity.
    fn of(&mut self, id: &str) -> &mut Value {
        let entity = self.entities.iter_mut().find(|entity| entity["id"] == id);
        &mut entity.unwrap()["components"]
    }
    fn lighting(&mut self, camera: &str) -> &mut Value {
        &mut self.of(camera)["Camera3D"]["lighting"]
    }
    fn camera(&mut self, id: &str, camera: Value) {
        self.entities
            .push(json!({"id": id, "name": id, "components": {
            "Transform": {"position": [0, 0, 0]}, "Camera3D": camera}}));
    }
    /// A cube of one texel per face with radiance `value`, whose coefficients agree with it.
    fn environment(&mut self, value: f32) -> Value {
        let face = format!("face-{value}.rgb32f");
        let bytes = [value; 3].map(f32::to_le_bytes).concat();
        self.files.insert(face.clone(), bytes);
        let mut diffuse = vec![[0.0; 3]; 9];
        diffuse[0] = [value; 3];
        json!({"edge": 1, "diffuse": diffuse, "mips": [vec![face; 6]]})
    }
    /// An `indirect` asset with that environment.
    fn sky(&mut self, id: &str, value: f32) -> Value {
        let environment = self.environment(value);
        let descriptor = json!({
            "version": 1,
            "environments": [environment],
            "global": {"environment": 0, "rotation": [0, 0, 0, 1], "intensity": 2.0},
        });
        self.asset(id, "indirect", descriptor.to_string().as_bytes());
        descriptor
    }
    fn descriptor(&mut self, id: &str, descriptor: &Value) {
        let bytes = descriptor.to_string().into_bytes();
        self.files.insert(format!("{id}.indirect"), bytes);
    }
    fn write(&self) -> PathBuf {
        let root = self.dir.path();
        let scene = json!({"schema": 1, "scene_id": "Hall", "entities": self.entities});
        let manifest = json!({"schema": 1, "name": "bake", "startup_scene": "scene.json",
            "assets": self.assets});
        fs::write(root.join("scene.json"), scene.to_string()).unwrap();
        fs::write(root.join("project.json"), manifest.to_string()).unwrap();
        fs::write(root.join("quad.json"), self.quad.to_string()).unwrap();
        for (path, bytes) in &self.files {
            fs::write(root.join(path), bytes).unwrap();
        }
        root.join("project.json")
    }
    fn collect(&self) -> CollectedScene {
        collect(&self.write(), &self.request).unwrap()
    }
    fn error(&self) -> LightmapToolError {
        collect(&self.write(), &self.request).expect_err("the scene must be refused")
    }
    fn code(&self) -> String {
        self.error().code().to_owned()
    }
    fn hash(&self) -> String {
        self.collect().input_hash
    }
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
}

#[test]
fn exposure_enters_lights_once_and_nothing_else() {
    let mut fixture = fixture();
    fixture.of("crate")["MeshMaterial"] = json!({"unlit": true, "tint": [0.5, 0.5, 0.5, 1.0]});
    fixture.of("crate")["LightmapStatic"] = json!({"receive": false});
    let collected = fixture.collect();
    let input = &collected.input;
    assert_eq!(collected.exposure, 0.5);

    let ids: Vec<&str> = input.lights.iter().map(|l| l.entity.as_str()).collect();
    assert_eq!(ids, ["lamp", "sun"]);
    let [lamp, sun] = input.lights.as_slice() else {
        panic!("two lights");
    };
    // 400 pi lm / 4 pi sr x 0.5 = 50 cd.
    assert!(close(lamp.intensity, [50.0; 3]), "{:?}", lamp.intensity);
    assert!(lamp.casts_shadows);
    assert_eq!(
        lamp.shape,
        BakeLightShape::Point {
            position: [0.0, 3.0, 0.0],
            range: 6.0
        }
    );
    // 8 lx x 0.5 = 4 lx, from +Z without a Transform.
    assert!(close(sun.intensity, [4.0; 3]), "{:?}", sun.intensity);
    assert!(!sun.casts_shadows);
    assert!(matches!(
        sun.shape,
        BakeLightShape::Directional { toward } if close(toward, [0.0, 0.0, 1.0])
    ));

    // Ambient and unlit colour are already exposed when authored.
    assert_eq!(input.sky, Sky::Constant([0.25; 3]));
    let [unlit, _] = input.instances.as_slice() else {
        panic!("two meshes");
    };
    assert_eq!(unlit.entity, "crate");
    assert!(unlit.material.unlit && unlit.receiver.is_none());
    assert_eq!(unlit.material.tint, [0.5; 3]);
}

#[test]
fn a_child_mesh_gets_its_world_matrix_material_and_receiver() {
    let collected = fixture().collect();
    let [floor] = collected.input.instances.as_slice() else {
        panic!("only the floor is static");
    };
    assert_eq!(floor.world_from_local[3], [10.0, 1.0, 0.0, 1.0]);
    assert_eq!(floor.world_from_local[0], [1.0, 0.0, 0.0, 0.0]);
    let material = floor.material;
    assert_eq!((material.tint, material.metallic), ([0.5, 0.25, 1.0], 0.75));
    // The texture of the material wins over that of the renderer.
    let texture = &collected.input.textures[material.base_color.unwrap()];
    assert_eq!(
        (texture.size, texture.pixels.as_slice()),
        ([1, 1], &[255, 0, 0, 255][..])
    );
    assert_eq!(collected.input.textures.len(), 1);
    let receiver = floor.receiver.unwrap();
    let hash = blake3::hash(b"floor");
    let seed = u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap());
    assert_eq!(
        (receiver.density, receiver.side, receiver.seed),
        (2.0, BakeSide::Back, seed)
    );
    let mesh = &collected.input.meshes[floor.mesh];
    assert_eq!(mesh.uv2[1], [1.0, 0.0]);
    assert_eq!((mesh.positions.len(), mesh.colors[0]), (4, [1.0; 3]));

    let mut plain = fixture();
    plain.of("floor")["MeshMaterial"] = json!({"metallic_roughness_texture": "red"});
    let collected = plain.collect();
    let material = collected.input.instances[0].material;
    let pixels = |index: Option<usize>| &collected.input.textures[index.unwrap()].pixels;
    assert_eq!(pixels(material.base_color), &[0, 0, 255, 255]);
    assert_eq!(pixels(material.metallic_roughness), &[255, 0, 0, 255]);
}

#[test]
fn an_atmosphere_on_an_inactive_camera_only_warns_unless_it_is_out_of_range() {
    let plain = fixture().collect();
    let mut fixture = fixture();
    fixture.camera("second", json!({"active": false, "atmosphere": {}}));
    let collected = fixture.collect();
    // The bake is that of the primary camera, which has none.
    assert_eq!(collected.input, plain.input);
    assert_eq!(collected.input_hash, plain.input_hash);
    let differs = ToolWarning::CameraAtmosphereDiffers {
        camera: "second".into(),
    };
    assert!(collected.warnings.contains(&differs));

    fixture.of("second")["Camera3D"]["atmosphere"] = json!({"planet_radius": -1});
    assert_eq!(fixture.code(), "camera3d.atmosphere.invalid");
}

#[test]
fn a_realtime_sky_is_left_out_and_refused_beside_probes() {
    let mut fixture = fixture();
    fixture.request.settings.sky = SkyMode::Realtime;
    let mut descriptor = fixture.sky("sky", 1.0);
    fixture.lighting("cam")["indirect"] = json!("sky");
    let collected = fixture.collect();
    assert_eq!(collected.input.sky, Sky::None);

    descriptor["probes"] = json!([{"id": "p", "positionAbsolute": [0, 0, 0], "scale": [1, 1, 1],
        "halfExtents": [1, 1, 1], "blendDistance": 0, "priority": 0,
        "lighting": {"environment": 0, "rotation": [0, 0, 0, 1], "intensity": 1}}]);
    fixture.descriptor("sky", &descriptor);
    assert_eq!(fixture.code(), "lightmap.sky.probes");
    fixture.request.settings.sky = SkyMode::Baked;
    fixture.collect();
}

#[test]
fn cameras_must_exist_and_agree_on_the_asset() {
    let mut fixture = fixture();
    fixture.request.camera = Some("floor".into());
    assert_eq!(fixture.code(), "lightmap.setting");
    fixture.request.camera = None;

    fixture.sky("a", 1.0);
    fixture.sky("b", 2.0);
    fixture.lighting("cam")["indirect"] = json!("b");
    fixture.camera(
        "also",
        json!({"active": false, "lighting": {"indirect": "a"}}),
    );
    let error = fixture.error();
    assert_eq!(error.code(), "lightmap.camera.conflict");
    assert!(matches!(
        error,
        LightmapToolError::CameraConflict { camera, asset, target }
            if camera == "also" && asset == "a" && target == "b"
    ));

    fixture.lighting("cam")["indirect"] = json!("quad");
    fixture.lighting("also")["indirect"] = json!("quad");
    assert_eq!(fixture.code(), "project.asset.kind");

    fixture
        .entities
        .retain(|e| e["id"] != "cam" && e["id"] != "also");
    assert_eq!(fixture.code(), "lightmap.camera.missing");
}

#[test]
fn the_primary_camera_is_the_requested_or_the_first_active_one() {
    let mut fixture = fixture();
    fixture.camera(
        "a-sleeping",
        json!({"active": false, "lighting": {"exposure": 2.0}}),
    );
    fixture.camera("z", json!({"lighting": {"exposure": 4.0}}));
    assert_eq!(fixture.collect().exposure, 0.5);
    fixture.request.camera = Some("a-sleeping".into());
    assert_eq!(fixture.collect().exposure, 2.0);
}

#[test]
fn meshes_that_move_or_change_shape_are_refused() {
    let custom = |name: &str, data: Value| json!({name: {"version": 1, "data": data}});
    let cases = [
        ("floor", custom("engine.SkinBinding", json!({}))),
        ("floor", custom("engine.MorphWeights", json!({}))),
        ("floor", custom("engine.Cloth", json!({}))),
        (
            "floor",
            custom("engine.PhysicsBody3D", json!({"motion": "dynamic"})),
        ),
        (
            "floor",
            custom("engine.PhysicsBody3D", json!({"motion": "kinematic"})),
        ),
        // `motion` is dynamic by default, and odd data must not pass.
        ("floor", custom("engine.PhysicsBody2D", json!({}))),
        ("floor", custom("engine.PhysicsBody3D", json!([1]))),
        ("room", custom("engine.PhysicsBody3D", json!({}))),
        ("lamp", custom("engine.CharacterController3D", json!({}))),
    ];
    for (entity, custom) in cases {
        let mut fixture = fixture();
        fixture.of(entity)["custom"] = custom.clone();
        assert_eq!(
            fixture.code(),
            "lightmap.static.invalid",
            "{entity} {custom}"
        );
    }
    // An animation moves the entities that it binds, from whichever entity plays it.
    for player in ["engine.AnimationPlayer", "engine.AnimationGraphPlayer"] {
        for (owner, bindings) in [
            ("crate", json!(["floor"])),
            ("crate", json!(["crate", "room"])),
            ("crate", json!(["lamp"])),
            ("floor", json!([])),
            ("room", json!([])),
        ] {
            let mut fixture = fixture();
            fixture.of(owner)["custom"] = custom(player, json!({"bindings": bindings}));
            assert_eq!(
                fixture.code(),
                "lightmap.static.invalid",
                "{player} on {owner} binds {bindings}"
            );
        }
    }
    // So do a ragdoll and a vehicle with the entities that they name as bones and wheels.
    for target in ["floor", "room", "lamp"] {
        for (name, data) in [
            ("engine.Ragdoll", json!({"bones": [{"bone": target}]})),
            ("engine.Vehicle3D", json!({"wheels": [{"entity": target}]})),
        ] {
            let mut fixture = fixture();
            fixture.of("crate")["custom"] = custom(name, data);
            let error = fixture.error();
            assert_eq!(error.code(), "lightmap.static.invalid", "{name} {target}");
            assert!(error.to_string().contains(name), "{error}");
        }
    }
    let mut streamed = fixture();
    streamed.of("floor")["MeshMaterial"]["texture"] = json!("stream:video");
    assert_eq!(streamed.code(), "lightmap.static.invalid");
    let mut unplaced = fixture();
    let floor = unplaced
        .entities
        .iter_mut()
        .find(|entity| entity["id"] == "floor")
        .unwrap()
        .as_object_mut()
        .unwrap();
    floor.remove("parent");
    floor["components"]
        .as_object_mut()
        .unwrap()
        .remove("Transform");
    assert_eq!(unplaced.code(), "lightmap.static.invalid");
    let mut flat = fixture();
    flat.of("floor")["Transform"]["scale"] = json!([1e-4, 1e-4, 1e-4]);
    assert_eq!(flat.code(), "lightmap.static.invalid");

    let mut fixed = fixture();
    fixed.of("floor")["custom"] = custom("engine.PhysicsBody3D", json!({"motion": "fixed"}));
    // A dynamic body that is not marked static is no reason to refuse the scene.
    fixed.of("crate")["custom"] = custom("engine.PhysicsBody3D", json!({"motion": "dynamic"}));
    fixed.collect();
}

#[test]
fn meshes_that_a_component_replaces_are_refused_by_name() {
    for name in [
        "engine.SkinBinding",
        "engine.MorphWeights",
        "engine.MorphPlayer",
        "engine.Cloth",
        "engine.SoftBody",
        "engine.FluidVolume",
        "engine.Destructible3D",
        "engine.Terrain",
        "engine.Foliage",
        "engine.WaterBody",
        "engine.Tilemap",
    ] {
        let mut fixture = fixture();
        fixture.of("floor")["custom"] = json!({name: {"version": 1, "data": {}}});
        let error = fixture.error();
        assert_eq!(error.code(), "lightmap.static.invalid", "{name}");
        assert!(error.to_string().contains(name), "{error}");
    }
}

#[test]
fn entities_that_a_timeline_or_the_network_moves_are_refused() {
    let sequence = |bindings: Value, property: &str, value: Value| {
        json!({"engine.SequencePlayer": {"version": 1, "data": {
            "bindings": bindings,
            "timeline": {"version": 1, "duration": 1.0, "tracks": [{
                "property": property, "binding": 0,
                "channel": {"keys": [{"time": 0.0, "value": value}]}}]}}}})
    };
    let replica = |authority: &str| json!({"engine.NetworkReplica": {"version": 1, "data": {"authority": authority}}});
    let position = json!([1.0, 2.0, 3.0]);
    for (owner, custom, name) in [
        (
            "crate",
            sequence(json!(["floor"]), "translation", position.clone()),
            "engine.SequencePlayer",
        ),
        (
            "crate",
            sequence(json!(["room"]), "scale", position.clone()),
            "engine.SequencePlayer",
        ),
        (
            "lamp",
            sequence(json!([]), "translation", position.clone()),
            "engine.SequencePlayer",
        ),
        ("lamp", replica("remote"), "engine.NetworkReplica"),
    ] {
        let mut fixture = fixture();
        fixture.of(owner)["custom"] = custom.clone();
        let error = fixture.error();
        assert_eq!(error.code(), "lightmap.static.invalid", "{owner} {custom}");
        assert!(error.to_string().contains(name), "{error}");
    }

    // A camera move, a dynamic target and an entity of the server change nothing in a bake.
    let base = fixture().collect();
    for (owner, custom) in [
        (
            "crate",
            sequence(json!(["cam", "floor"]), "camera_fov", json!(1.0)),
        ),
        ("crate", sequence(json!([]), "translation", position)),
        ("lamp", replica("server")),
    ] {
        let mut fixture = fixture();
        fixture.of(owner)["custom"] = custom.clone();
        let collected = fixture.collect();
        assert_eq!(collected.input, base.input, "{owner} {custom}");
        assert_eq!(collected.input_hash, base.input_hash, "{owner} {custom}");
    }
}

#[test]
fn a_receiver_needs_uv2_but_an_occluder_does_not() {
    let mut fixture = fixture();
    fixture.quad.as_object_mut().unwrap().remove("uv2");
    let error = fixture.error();
    assert_eq!(error.code(), "lightmap.uv2.missing");
    assert!(matches!(
        error,
        LightmapToolError::Bake(LightmapError::MissingUv2 { entities }) if entities == ["floor"]
    ));

    // Another receiver, so that the scene still has something to bake.
    let bare = fixture.quad.clone();
    fixture.quad["uv2"] = json!([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]]);
    fixture.asset("bare", "mesh", bare.to_string().as_bytes());
    fixture.asset("custom", "shader", b"// never compiled by a bake");
    fixture.of("crate")["LightmapStatic"] = json!({});
    fixture.of("floor")["MeshRenderer"]["mesh"] = json!("bare");
    for occluder in [
        json!({"MeshMaterial": {"shader": "custom"}, "LightmapStatic": {}}),
        json!({"MeshMaterial": {}, "LightmapStatic": {"receive": false}}),
    ] {
        for (name, value) in occluder.as_object().unwrap() {
            fixture.of("floor")[name] = value.clone();
        }
        let collected = fixture.collect();
        let floor = &collected.input.instances[1];
        assert_eq!(floor.entity, "floor");
        assert!(floor.receiver.is_none());
        assert!(collected.input.instances[0].receiver.is_some());
    }
}

#[test]
fn every_level_needs_uv2_and_a_different_layout_warns() {
    let mut fixture = fixture();
    let mut level = fixture.quad.clone();
    fixture.of("floor")["MeshLods"] = json!({"meshes": ["low"], "thresholds": [0.5, 0.1]});
    fixture.asset("low", "mesh", level.to_string().as_bytes());
    let warnings = fixture.collect().warnings;
    assert!(
        !warnings
            .iter()
            .any(|w| matches!(w, ToolWarning::LodMismatch { .. }))
    );

    level["uv2"] = json!([[1.0, 1.0], [0.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    fixture
        .files
        .insert("low.mesh".into(), level.to_string().into_bytes());
    let expected = ToolWarning::LodMismatch {
        entity: "floor".into(),
        level: 1,
    };
    assert!(fixture.collect().warnings.contains(&expected));

    level.as_object_mut().unwrap().remove("uv2");
    fixture
        .files
        .insert("low.mesh".into(), level.to_string().into_bytes());
    assert_eq!(fixture.code(), "lightmap.uv2.missing");
    // An occluder is only traced at level 0.
    fixture.of("floor")["LightmapStatic"] = json!({"receive": false});
    fixture.of("crate")["LightmapStatic"] = json!({});
    fixture.collect();
}

#[test]
fn nothing_marked_and_transparent_meshes_leave_nothing_to_bake() {
    let mut fixture = fixture();
    fixture.of("floor")["MeshMaterial"]["transparent"] = json!(true);
    assert_eq!(fixture.code(), "lightmap.static.missing");
    fixture.of("crate")["LightmapStatic"] = json!({});
    let collected = fixture.collect();
    assert_eq!(collected.input.instances.len(), 1);
    assert_eq!(collected.input.instances[0].entity, "crate");
}

#[test]
fn problems_that_do_not_stop_a_bake_are_warnings() {
    let mut fixture = fixture();
    let mut descriptor = fixture.sky("sky", 1.0);
    descriptor["environments"][0]["diffuse"][0] = json!([0.5, 0.5, 0.5]);
    fixture.descriptor("sky", &descriptor);
    fixture.lighting("cam")["indirect"] = json!("sky");
    fixture.camera("second", json!({"active": false}));
    fixture.of("second")["RayTracing"] = json!({"diffuse_gi": {"enabled": true}});
    fixture.camera(
        "third",
        json!({"lighting": {"exposure": 0.5}, "render_features": {"engine.rt.gi": false}}),
    );
    fixture.of("third")["RayTracing"] = json!({"diffuse_gi": {"enabled": true}});

    let collected = fixture.collect();
    assert_eq!(collected.cameras_to_set, ["second", "third"]);
    let [exposure, gi, environment, lights] = collected.warnings.as_slice() else {
        panic!("{:?}", collected.warnings);
    };
    assert_eq!(
        exposure,
        &ToolWarning::CameraExposureDiffers {
            camera: "second".into(),
            exposure: 1.0
        }
    );
    assert_eq!(
        gi,
        &ToolWarning::ScreenGiReplacesLightmap {
            camera: "second".into()
        }
    );
    // The cube gives 1, the coefficients 0.5.
    assert!(matches!(
        environment,
        ToolWarning::EnvironmentMismatch { asset, relative }
            if asset == "sky" && (relative - 0.5).abs() < 1e-3
    ));
    assert_eq!(
        lights,
        &ToolWarning::LightsWithoutShadows {
            lights: vec!["sun".into()]
        }
    );
}

#[test]
fn static_entities_over_ten_kilometres_from_the_origin_are_warned_about() {
    let limit = 10_000.0_f32;
    let far = |fixture: &Fixture| {
        let warnings = fixture.collect().warnings;
        let mut found = warnings.into_iter().filter_map(|warning| match warning {
            ToolWarning::FarFromOrigin { entities } => Some(entities),
            _ => None,
        });
        let entities = found.next().unwrap_or_default();
        assert_eq!(found.next(), None, "one warning names them all");
        entities
    };
    // The room carries the floor, which is a receiver; the crate only occludes. The sun has no
    // use for a position, and the camera is not static.
    let place = |x: f32, y: f32, z: f32| {
        let mut fixture = fixture();
        fixture.of("room")["Transform"]["position"] = json!([x, 0, 0]);
        fixture.of("lamp")["Transform"]["position"] = json!([0, y, 0]);
        fixture.of("lamp")["SpotLight"] = json!({});
        fixture.of("crate")["Transform"]["position"] = json!([0, 0, z]);
        fixture.of("crate")["LightmapStatic"] = json!({"receive": false});
        fixture.of("sun")["Transform"] = json!({"position": [1e6, 0, 0]});
        fixture.of("cam")["Transform"]["position"] = json!([1e6, 0, 0]);
        fixture
    };
    let (none, beyond) = (Vec::<String>::new(), limit.next_up());
    assert_eq!(far(&place(limit, -limit, limit)), none);
    assert_eq!(far(&place(limit.next_down(), 0.0, 0.0)), none);
    assert_eq!(far(&place(beyond, 0.0, 0.0)), ["floor"]);
    assert_eq!(far(&place(0.0, -beyond, 0.0)), ["lamp"]);
    assert_eq!(far(&place(0.0, 0.0, beyond)), ["crate"]);
    assert_eq!(
        far(&place(beyond, beyond, -beyond)),
        ["crate", "floor", "lamp"]
    );

    // An absolute position counts, and the `Transform` that it replaces does not.
    let mut absolute = place(0.0, beyond, 0.0);
    let custom = |x: f64| json!({"engine.AbsolutePosition": {"version": 1, "data": {"position": [x, 0.0, 0.0]}}});
    absolute.of("lamp")["custom"] = custom(10_000.0);
    assert_eq!(far(&absolute), none);
    absolute.of("lamp")["custom"] = custom(-10_000.01);
    assert_eq!(far(&absolute), ["lamp"]);
}

type Edit = fn(&mut Fixture);

#[test]
fn the_hash_changes_with_every_baked_input() {
    let base = fixture().hash();
    let edits: [(&str, Edit); 39] = [
        ("texture byte", |f| {
            f.files
                .insert("red.texture".into(), b"P3\n1 1\n255\n254 0 0\n".to_vec());
        }),
        ("metallic texture", |f| {
            f.of("floor")["MeshMaterial"]["metallic_roughness_texture"] = json!("blue");
        }),
        ("position", |f| {
            f.quad["vertices"][0]["position"][1] = json!(0.5);
        }),
        ("uv", |f| f.quad["vertices"][0]["uv"][0] = json!(0.5)),
        ("colour", |f| {
            f.quad["vertices"][0]["color"][2] = json!(0.5);
        }),
        ("uv2", |f| f.quad["uv2"][0][0] = json!(0.125)),
        ("normal", |f| f.quad["normals"][0] = json!([1.0, 0.0, 0.0])),
        ("indices", |f| f.quad["indices"] = json!([0, 2, 1])),
        ("transform", |f| {
            f.of("floor")["Transform"]["scale"] = json!([2, 1, 1]);
        }),
        ("parent transform", |f| {
            f.of("room")["Transform"]["position"][0] = json!(11);
        }),
        ("tint", |f| {
            f.of("floor")["MeshMaterial"]["tint"][0] = json!(0.75);
        }),
        ("metallic", |f| {
            f.of("floor")["MeshMaterial"]["metallic"] = json!(0.5);
        }),
        ("unlit", |f| {
            f.of("floor")["MeshMaterial"]["unlit"] = json!(true);
        }),
        ("cast_shadows", |f| {
            f.of("floor")["MeshMaterial"]["cast_shadows"] = json!(false);
        }),
        ("side", |f| {
            f.of("floor")["LightmapStatic"]["side"] = json!("front");
        }),
        ("density", |f| {
            f.of("floor")["LightmapStatic"]["density"] = json!(3.0);
        }),
        ("another static mesh", |f| {
            f.of("crate")["LightmapStatic"] = json!({"receive": false});
        }),
        ("lux", |f| {
            f.of("sun")["DirectionalLight"]["lux"] = json!(9.0)
        }),
        ("sun colour", |f| {
            f.of("sun")["DirectionalLight"]["color"] = json!([1.0, 1.0, 0.5]);
        }),
        ("sun shadows", |f| {
            f.of("sun")["DirectionalLight"]["shadows"] = json!({"enabled": true});
        }),
        ("lumens", |f| {
            f.of("lamp")["PointLight"]["lumens"] = json!(1.0)
        }),
        ("range", |f| {
            f.of("lamp")["PointLight"]["range"] = json!(7.0)
        }),
        ("lamp shadows", |f| {
            f.of("lamp")["PointLight"]["shadows"]["enabled"] = json!(false);
        }),
        ("light position", |f| {
            f.of("lamp")["Transform"]["position"][1] = json!(4);
        }),
        ("light switched off", |f| {
            f.of("lamp")["PointLight"]["enabled"] = json!(false);
        }),
        ("spot", |f| f.of("lamp")["SpotLight"] = json!({})),
        ("rectangle", |f| f.of("lamp")["AreaLight"] = json!({})),
        ("exposure", |f| f.lighting("cam")["exposure"] = json!(0.25)),
        ("ambient", |f| f.lighting("cam")["ambient"] = json!(0.5)),
        ("environment", |f| {
            f.sky("sky", 1.0);
            f.lighting("cam")["indirect"] = json!("sky");
        }),
        ("texels_per_metre", |f| {
            f.request.settings.texels_per_metre = 4.0
        }),
        ("samples", |f| f.request.settings.samples = 2),
        ("bounces", |f| f.request.settings.bounces = 1),
        ("max_edge", |f| f.request.settings.max_edge = 512),
        ("padding", |f| f.request.settings.padding = 3),
        ("sky", |f| f.request.settings.sky = SkyMode::Realtime),
        ("seed", |f| f.request.settings.seed = 1),
        ("denoise", |f| f.request.settings.denoise = false),
        ("seams", |f| f.request.settings.seams = true),
    ];
    let mut seen = BTreeMap::from([(base, "nothing")]);
    for (name, edit) in edits {
        let mut changed = fixture();
        edit(&mut changed);
        if let Some(other) = seen.insert(changed.hash(), name) {
            panic!("{name} gives the hash of {other}");
        }
    }
}

#[test]
fn an_absolute_position_enters_the_hash_in_place_of_the_transform_position() {
    let absolute = |x: f64| json!({"engine.AbsolutePosition": {"version": 1, "data": {"position": [x, 0.0, 0.0]}}});
    // Where the lamp and the floor, which is 1 above the room, are baked.
    let places = |collected: &CollectedScene| {
        let lamp = &collected.input.lights[0];
        let BakeLightShape::Point { position, .. } = lamp.shape else {
            panic!("the lamp is a point light");
        };
        (position, collected.input.instances[0].world_from_local[3])
    };
    // A static light at the root, and the parent of the static floor.
    let at_10 = [
        ("lamp", ([10.0, 0.0, 0.0], [10.0, 1.0, 0.0, 1.0])),
        ("room", ([0.0, 3.0, 0.0], [10.0, 1.0, 0.0, 1.0])),
    ];
    let at_20 = [
        ([20.0, 0.0, 0.0], [10.0, 1.0, 0.0, 1.0]),
        ([0.0, 3.0, 0.0], [20.0, 1.0, 0.0, 1.0]),
    ];
    for ((root, expected), moved_to) in at_10.into_iter().zip(at_20) {
        let mut placed = fixture();
        placed.of(root)["custom"] = absolute(10.0);
        let base = placed.collect();
        assert_eq!(places(&base), expected, "{root}");

        placed.of(root)["Transform"]["position"] = json!([3, 4, 5]);
        let ignored = placed.collect();
        assert_eq!(places(&ignored), expected, "{root}");
        assert_eq!(ignored.input, base.input, "{root}");
        assert_eq!(ignored.input_hash, base.input_hash, "{root}");

        placed.of(root)["custom"] = absolute(20.0);
        let moved = placed.collect();
        assert_eq!(places(&moved), moved_to, "{root}");
        assert_ne!(moved.input_hash, base.input_hash, "{root}");

        // Without the component the `Transform` counts again, in the bake and in the hash.
        placed.of(root)["custom"] = json!({});
        let plain = placed.collect();
        assert_ne!(places(&plain), expected, "{root}");
        assert_ne!(plain.input_hash, base.input_hash, "{root}");

        placed.of(root)["custom"] = absolute(10.0);
        placed.of(root)["Transform"]["scale"] = json!([2, 2, 2]);
        assert_ne!(placed.hash(), base.input_hash, "{root} scale");
    }

    // A static mesh at the root.
    let mut mesh = fixture();
    mesh.of("crate")["LightmapStatic"] = json!({});
    mesh.of("crate")["custom"] = absolute(10.0);
    let base = mesh.hash();
    mesh.of("crate")["Transform"]["position"] = json!([3, 4, 5]);
    let placed = mesh.collect();
    let instance = &placed.input.instances[0];
    assert_eq!(instance.entity, "crate");
    assert_eq!(instance.world_from_local[3], [10.0, 0.0, 0.0, 1.0]);
    assert_eq!(placed.input_hash, base);
    mesh.of("crate")["custom"] = absolute(20.0);
    let moved = mesh.collect();
    let instance = &moved.input.instances[0];
    assert_eq!(instance.world_from_local[3], [20.0, 0.0, 0.0, 1.0]);
    assert_ne!(moved.input_hash, base);
}

#[test]
fn an_absolute_position_is_refused_on_a_child_and_outside_its_limits() {
    let absolute = |position: Value| json!({"engine.AbsolutePosition": {"version": 1, "data": {"position": position}}});
    for (entity, position) in [
        ("floor", json!([10, 0, 0])),
        ("lamp", json!([1e13, 0, 0])),
        ("lamp", json!("odd")),
    ] {
        let mut fixture = fixture();
        fixture.of(entity)["custom"] = absolute(position.clone());
        let error = fixture.error();
        assert!(
            matches!(error, LightmapToolError::Project(_)),
            "{entity} at {position}: {error}"
        );
    }
}

#[test]
fn changing_the_bake_mode_invalidates_the_light_hash() {
    let mut lights = fixture();
    let original = lights.hash();
    lights.of("lamp")["LightmapStatic"]["bake"] = json!("indirect");
    assert_eq!(original, lights.hash());
    lights.of("lamp")["LightmapStatic"]["bake"] = json!("all");
    assert_ne!(original, lights.hash());
}

#[test]
fn the_hash_covers_the_cone_and_the_size_of_a_light() {
    let mut lights = fixture();
    lights.of("lamp")["SpotLight"] =
        json!({"inner_angle_radians": 0.25, "outer_angle_radians": 0.5});
    lights.of("lamp")["AreaLight"] = json!({"width": 1.0, "height": 2.0});
    let mut seen = vec![lights.hash()];
    for (light, field, value) in [
        ("SpotLight", "inner_angle_radians", json!(0.125)),
        ("SpotLight", "outer_angle_radians", json!(0.75)),
        ("SpotLight", "shadows", json!({"enabled": true})),
        ("AreaLight", "width", json!(3.0)),
        ("AreaLight", "height", json!(3.0)),
        ("AreaLight", "two_sided", json!(true)),
        ("AreaLight", "shadows", json!({"enabled": true})),
    ] {
        let before = lights.of("lamp")[light].clone();
        lights.of("lamp")[light][field] = value;
        let hash = lights.hash();
        assert!(!seen.contains(&hash), "{light}.{field}");
        seen.push(hash);
        lights.of("lamp")[light] = before;
    }
}

#[test]
fn the_hash_covers_the_environment_but_not_what_only_the_renderer_reads() {
    let mut fixture = fixture();
    let base = fixture.sky("sky", 1.0);
    fixture.lighting("cam")["indirect"] = json!("sky");
    let hash = fixture.hash();

    let mut rotated = base.clone();
    rotated["global"]["rotation"] = json!([1, 0, 0, 0]);
    let mut dimmed = base.clone();
    dimmed["global"]["intensity"] = json!(1.0);
    let mut brighter = base.clone();
    brighter["environments"][0] = fixture.environment(3.0);
    for (name, changed) in [
        ("rotation", rotated),
        ("intensity", dimmed),
        ("face", brighter),
    ] {
        fixture.descriptor("sky", &changed);
        assert_ne!(fixture.hash(), hash, "{name}");
    }

    // The coefficients serve the renderer only, and the environment replaces the ambient.
    let mut coefficients = base.clone();
    coefficients["environments"][0]["diffuse"][0] = json!([0.5, 0.5, 0.5]);
    fixture.descriptor("sky", &coefficients);
    fixture.lighting("cam")["ambient"] = json!(0.75);
    assert_eq!(fixture.hash(), hash);
}

#[test]
fn the_hash_ignores_what_a_bake_does_not_read() {
    let base = fixture().hash();
    let edits: [(&str, Edit); 17] = [
        ("dynamic entity", |f| {
            f.of("crate")["Transform"]["position"] = json!([4, 4, 4]);
        }),
        ("dynamic light", |f| f.of("crate")["PointLight"] = json!({})),
        ("a name", |f| {
            for entity in &mut f.entities {
                entity["name"] = json!("other");
            }
        }),
        ("negative zero", |f| {
            f.of("floor")["Transform"]["position"] = json!([-0.0, 1.0, -0.0]);
            f.quad["vertices"][0]["position"] = json!([-0.0, 0.0, 0.0]);
        }),
        ("camera transform", |f| {
            f.of("cam")["Transform"]["position"] = json!([7, 7, 7]);
        }),
        ("second camera", |f| f.camera("second", json!({}))),
        ("order of the entities", |f| f.entities.reverse()),
        ("order of the assets", |f| f.assets.reverse()),
        ("asset ID", |f| {
            f.assets[0]["id"] = json!("renamed");
            for entity in ["crate", "floor"] {
                f.of(entity)["MeshRenderer"]["mesh"] = json!("renamed");
            }
        }),
        ("unused asset", |f| {
            f.asset("more", "texture", b"P3\n1 1\n255\n9 9 9\n");
        }),
        ("texture that the material hides", |f| {
            f.of("floor")["MeshRenderer"]["texture"] = json!("red");
        }),
        ("roughness and normal map", |f| {
            let material = &mut f.of("floor")["MeshMaterial"];
            material["roughness"] = json!(0.25);
            material["normal_texture"] = json!("blue");
            material["normal_scale"] = json!(2.0);
            material["receive_shadows"] = json!(false);
            material["tint"][3] = json!(0.5);
        }),
        ("shadow quality", |f| {
            f.of("lamp")["PointLight"]["shadows"]["resolution"] = json!(1024);
        }),
        ("light that is off", |f| {
            f.of("lamp")["SpotLight"] = json!({"enabled": false});
        }),
        ("unrelated file", |f| {
            f.files.insert("notes.txt".into(), b"a\r\nb\r\n".to_vec());
        }),
        ("ID of the parent", |f| {
            for entity in &mut f.entities {
                if entity["id"] == "room" {
                    entity["id"] = json!("hall");
                }
                if entity["parent"] == "room" {
                    entity["parent"] = json!("hall");
                }
            }
        }),
        ("text of a texture file", |f| {
            f.files.insert(
                "red.texture".into(),
                b"P3 # comment\r\n1 1 255\r\n255 0 0".to_vec(),
            );
        }),
    ];
    for (name, edit) in edits {
        let mut changed = fixture();
        edit(&mut changed);
        assert_eq!(changed.hash(), base, "{name}");
    }
}

#[test]
fn line_endings_change_the_file_hash_only() {
    let fixture = fixture();
    let first = fixture.collect();
    let manifest = fixture.write();
    let scene = fixture.dir.path().join("scene.json");
    let value: Value = serde_json::from_slice(&fs::read(&scene).unwrap()).unwrap();
    let text = serde_json::to_string_pretty(&value).unwrap();
    fs::write(&scene, text.replace('\n', "\r\n")).unwrap();
    let second = collect(&manifest, &fixture.request).unwrap();
    assert_eq!(first.input_hash, second.input_hash);
    assert_eq!(first.manifest, second.manifest);
    assert_ne!(first.scene.hash, second.scene.hash);
    let bytes = fs::read(&scene).unwrap();
    assert_eq!(second.scene.hash, blake3::hash(&bytes).to_hex().to_string());
    assert_eq!(second.scene.path, fs::canonicalize(&scene).unwrap());
}

/// The project as a publish leaves it: a new asset with maps, a binding and a camera reference.
fn publish(fixture: &mut Fixture, asset: &str, payload: bool) {
    let maps = json!({"version": 1, "lightmaps": [{"size": [2, 1], "path": "floor.rgb32f"}]});
    fixture.asset(asset, "indirect", maps.to_string().as_bytes());
    fixture.lighting("cam")["indirect"] = json!(asset);
    fixture.of("floor")["MeshLightmap"] = json!({"lightmap": 0});
    if payload {
        fixture.files.insert("floor.rgb32f".into(), vec![0; 24]);
    }
}

#[test]
fn a_project_without_its_payloads_collects_with_the_same_hash() {
    let before = fixture().collect();
    let BakeTarget::New { asset, path } = &before.target else {
        panic!("{:?}", before.target);
    };
    let key = asset.strip_prefix("lightmaps-").unwrap();
    let expected = format!("assets/lightmaps/{key}/indirect.json");
    assert_eq!(path, &PathBuf::from(expected));
    assert!(key.starts_with("hall-") && key.len() == 13, "{key}");
    assert_eq!(before.cameras_to_set, ["cam"]);

    for payload in [true, false] {
        let mut after = fixture();
        publish(&mut after, asset, payload);
        // Another scene lost its maps too.
        let other = json!({"version": 1, "lightmaps": [{"size": [4, 4], "path": "gone.rgb32f"}]});
        after.asset("other", "indirect", other.to_string().as_bytes());
        let collected = after.collect();
        assert_eq!(collected.input_hash, before.input_hash);
        assert_eq!(collected.input, before.input);
        assert!(collected.cameras_to_set.is_empty());
        let BakeTarget::Existing {
            asset: target,
            descriptor,
        } = &collected.target
        else {
            panic!("{:?}", collected.target);
        };
        assert_eq!(target, asset);
        let bytes = &after.files[&format!("{asset}.indirect")];
        assert_eq!(descriptor.hash, blake3::hash(bytes).to_hex().to_string());

        // After a crash before the scene was written, no camera names the asset yet.
        after
            .lighting("cam")
            .as_object_mut()
            .unwrap()
            .remove("indirect");
        after
            .of("floor")
            .as_object_mut()
            .unwrap()
            .remove("MeshLightmap");
        let collected = after.collect();
        assert!(matches!(
            &collected.target,
            BakeTarget::Existing { asset: target, .. } if target == asset
        ));
        assert_eq!(collected.cameras_to_set, ["cam"]);
        assert_eq!(collected.input_hash, before.input_hash);
    }
}

#[test]
fn the_sky_is_the_environment_that_the_primary_camera_will_get() {
    let mut fixture = fixture();
    fixture.sky("sky", 3.0);
    fixture.camera(
        "second",
        json!({"active": false, "lighting": {"indirect": "sky"}}),
    );
    let collected = fixture.collect();
    assert_eq!(collected.cameras_to_set, ["cam"]);
    let faces = std::array::from_fn(|_| vec![[3.0; 3]]);
    // Exposure 0.5 does not enter: the cube is authored exposed.
    assert_eq!(
        collected.input.sky,
        Sky::Cube {
            edge: 1,
            faces,
            rotation: [0.0, 0.0, 0.0, 1.0],
            intensity: 2.0
        }
    );
    fixture.lighting("cam")["indirect"] = json!("sky");
    assert_eq!(fixture.hash(), collected.input_hash);
}

#[test]
fn the_texel_budget_leaves_out_the_maps_that_are_replaced() {
    // 128 MiB less 32 KiB, over the 4 bytes per texel of the RGB9E5 maps that a bake writes.
    assert_eq!(fixture().collect().texel_budget, 33_546_240);
    let mut fixture = fixture();
    publish(&mut fixture, "maps", false);
    assert_eq!(fixture.collect().texel_budget, 33_546_240);
    // Maps that stay count in their own format: 12 bytes per texel without one.
    let mut other = |id: &str, map: Value| {
        let descriptor = json!({"version": 1, "lightmaps": [map]});
        fixture.asset(id, "indirect", descriptor.to_string().as_bytes());
        fixture.collect().texel_budget
    };
    let float = other("float", json!({"size": [2048, 1024], "path": "gone"}));
    assert_eq!(float, 33_546_240 - 3 * 2_097_152);
    let packed = json!({"size": [2048, 1024], "path": "gone", "format": "rgb9e5"});
    assert_eq!(other("packed", packed), float - 2_097_152);
}

#[test]
fn large_scenes_are_refused_before_they_are_built() {
    let mark =
        |id: String, components: Value| json!({"id": id, "name": id, "components": components});
    let mut receivers = fixture();
    let mut lights = fixture();
    for index in 0..4096 {
        receivers.entities.push(mark(
            format!("m{index}"),
            json!({"Transform": {"position": [0, 0, 0]}, "MeshRenderer": {"mesh": "quad"},
                "LightmapStatic": {}}),
        ));
    }
    for index in 0..1023 {
        lights.entities.push(mark(
            format!("l{index}"),
            json!({"DirectionalLight": {}, "LightmapStatic": {}}),
        ));
    }
    // A header alone declares 8192 x 8192 texels; five of them decode to 1.25 GiB. Decoding one
    // would fail with another code.
    let mut textures = fixture();
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    png.extend([8192u32.to_be_bytes(), 8192u32.to_be_bytes()].concat());
    for index in 0..5 {
        let id = format!("t{index}");
        textures.asset(&id, "texture", &png);
        textures.entities.push(mark(
            format!("m{index}"),
            json!({"Transform": {"position": [0, 0, 0]},
                "MeshRenderer": {"mesh": "quad", "texture": id},
                "LightmapStatic": {"receive": false}}),
        ));
    }
    // Five instances of a million triangles.
    let mut triangles = fixture();
    triangles.quad["indices"] = json!([0, 2, 1].repeat(1_000_000));
    for index in 0..4 {
        triangles.entities.push(mark(
            format!("m{index}"),
            json!({"Transform": {"position": [0, 0, 0]}, "MeshRenderer": {"mesh": "quad"},
                "LightmapStatic": {"receive": false}}),
        ));
    }
    for (name, fixture) in [
        ("static receivers", receivers),
        ("static lights", lights),
        ("decoded texture bytes", textures),
        ("static triangles", triangles),
    ] {
        let error = fixture.error();
        assert_eq!(error.code(), "lightmap.limit", "{error}");
        assert!(matches!(
            error,
            LightmapToolError::Bake(LightmapError::Limit { what, .. }) if what == name
        ));
    }
    let mut samples = fixture();
    samples.request.settings = BakeSettings {
        samples: 16_386,
        ..BakeSettings::default()
    };
    assert_eq!(samples.code(), "lightmap.setting");
}

#[test]
fn paths_and_payloads_from_the_project_are_checked() {
    let mut outside = fixture();
    outside.request.scene = Some("../scene.json".into());
    assert_eq!(outside.code(), "project.path.outside_root");
    outside.request.scene = Some("none.json".into());
    assert_eq!(outside.code(), "project.asset.missing");

    type Edit = fn(&mut Value);
    let cases: [(&str, Edit, &str); 6] = [
        (
            "face outside",
            |d| d["environments"][0]["mips"][0][3] = json!("../face"),
            "project.path.outside_root",
        ),
        (
            "map outside",
            |d| d["lightmaps"] = json!([{"size": [1, 1], "path": "../map"}]),
            "project.path.outside_root",
        ),
        (
            "missing face",
            |d| d["environments"][0]["mips"][0][3] = json!("none"),
            "project.asset.missing",
        ),
        (
            "long face",
            |d| d["environments"][0]["mips"][0][3] = json!("long"),
            "project.file.too_large",
        ),
        (
            "nonfinite face",
            |d| d["environments"][0]["mips"][0][3] = json!("nan"),
            "asset.indirect.invalid",
        ),
        (
            "unknown field",
            |d| d["bake"] = json!(1),
            "project.document.malformed",
        ),
    ];
    for (name, edit, code) in cases {
        let mut fixture = fixture();
        let mut descriptor = fixture.sky("sky", 1.0);
        fixture.lighting("cam")["indirect"] = json!("sky");
        fixture.files.insert("long".into(), vec![0; 13]);
        fixture
            .files
            .insert("nan".into(), [f32::NAN; 3].map(f32::to_le_bytes).concat());
        edit(&mut descriptor);
        fixture.descriptor("sky", &descriptor);
        assert_eq!(fixture.code(), code, "{name}");
    }
}
