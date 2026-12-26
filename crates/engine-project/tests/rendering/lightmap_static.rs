//! The authored `LightmapStatic` mark: defaults, validation, the scene snapshot and the schema.
use engine_project::{Error, Project, Runtime, Scene, rendering3d::*};
use serde_json::{Value, json};
use std::fs;

const LIGHTS: [&str; 4] = ["DirectionalLight", "PointLight", "SpotLight", "AreaLight"];

fn entity(id: &str, components: &Value) -> Value {
    let mut entity = json!({"id":id,"name":id,"components":{"Transform":{"position":[0,0,0]}}});
    for (name, value) in components.as_object().unwrap() {
        entity["components"][name] = value.clone();
    }
    entity
}

/// A marked mesh, with `mark` as its `LightmapStatic`.
fn marked_mesh(mark: &Value) -> Value {
    json!({"MeshRenderer":{"mesh":"quad"},"LightmapStatic":mark})
}

fn scene(entities: &Value) -> serde_json::Result<Scene> {
    serde_json::from_value(json!({"schema":1,"scene_id":"scene","entities":entities}))
}

/// Validates a scene that holds one entity with `components`.
fn validate(components: &Value) -> Result<(), Error> {
    scene(&json!([entity("e", components)])).unwrap().validate()
}

/// The code and message of the only diagnostic of a rejected entity.
fn rejection(components: &Value) -> (String, String) {
    let error = validate(components).unwrap_err();
    assert_eq!(error.diagnostics.len(), 1, "{components}: {error}");
    let diagnostic = &error.diagnostics[0];
    (diagnostic.code.clone(), diagnostic.message.clone())
}

fn runtime(entities: &Value) -> (tempfile::TempDir, Runtime) {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, value: Value| {
        fs::write(dir.path().join(name), serde_json::to_vec(&value).unwrap()).unwrap();
    };
    let vertex =
        |x: f32, y: f32| json!({"position":[x,y,0.0],"uv":[0.0,0.0],"color":[1.0,1.0,1.0,1.0]});
    write(
        "quad.json",
        json!({"vertices":[vertex(-1.0,-1.0),vertex(1.0,-1.0),vertex(1.0,1.0),vertex(-1.0,1.0)],
            "indices":[0,1,2,0,2,3]}),
    );
    write(
        "scene.json",
        json!({"schema":1,"scene_id":"scene","entities":entities}),
    );
    write(
        "project.json",
        json!({"schema":1,"name":"static","startup_scene":"scene.json",
            "assets":[{"id":"quad","kind":"mesh","path":"quad.json"}]}),
    );
    let project = Project::load(dir.path().join("project.json")).unwrap();
    let runtime = Runtime::new(project).unwrap();
    (dir, runtime)
}

#[test]
fn defaults_apply_and_json_round_trips_every_field() {
    validate(&json!({"DirectionalLight": {}, "LightmapStatic": {"bake": "all"}})).unwrap();
    assert!(validate(&marked_mesh(&json!({"bake": "all"}))).is_err());
    assert!(serde_json::from_value::<LightmapStatic>(json!({"bake": "other"})).is_err());
    let empty: LightmapStatic = serde_json::from_value(json!({})).unwrap();
    assert_eq!(empty, LightmapStatic::default());
    assert_eq!(
        serde_json::to_value(&empty).unwrap(),
        json!({"version":1,"density":1.0,"receive":true,"side":"front","bake":"indirect"})
    );
    let authored =
        json!({"version":1,"density":2.5,"receive":false,"side":"back","bake":"indirect"});
    let mark: LightmapStatic = serde_json::from_value(authored.clone()).unwrap();
    assert_eq!(
        mark,
        LightmapStatic {
            version: 1,
            density: 2.5,
            receive: false,
            side: LightmapSide::Back,
            bake: LightBake::Indirect,
        }
    );
    assert_eq!(serde_json::to_value(&mark).unwrap(), authored);
}

#[test]
fn unknown_fields_and_sides_do_not_parse() {
    for bad in [
        json!({"densty":1.0}),
        json!({"side":"both"}),
        json!({"side":"Front"}),
    ] {
        let parsed = scene(&json!([entity("e", &marked_mesh(&bad))]));
        assert!(parsed.is_err(), "{bad}");
    }
}

#[test]
fn a_wrong_version_or_density_is_rejected_with_its_code() {
    let mark = |density: f32| LightmapStatic {
        density,
        ..Default::default()
    };
    for density in [0.01, 1.0, 100.0] {
        mark(density).validate().unwrap();
    }
    for density in [
        0.0,
        0.009,
        -1.0,
        100.1,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        let error = mark(density).validate().unwrap_err();
        assert_eq!(
            error.diagnostics[0].code, "lightmap_static.invalid",
            "{density}"
        );
    }
    // Scene validation applies the same rules.
    for bad in [
        json!({"version":2}),
        json!({"density":0.0}),
        json!({"density":101}),
    ] {
        let (code, _) = rejection(&marked_mesh(&bad));
        assert_eq!(code, "lightmap_static.invalid", "{bad}");
    }
}

#[test]
fn the_mark_needs_a_mesh_or_a_light() {
    validate(&marked_mesh(&json!({}))).unwrap();
    for light in LIGHTS {
        validate(&json!({light:{},"LightmapStatic":{}})).unwrap();
    }
    for other in [
        json!({"LightmapStatic":{}}),
        json!({"LightmapStatic":{},"Camera3D":{}}),
    ] {
        let (code, message) = rejection(&other);
        assert_eq!(code, "scene.component.invalid", "{other}");
        assert!(message.contains("MeshRenderer or a light"), "{message}");
    }
}

#[test]
fn a_light_without_a_mesh_keeps_the_mesh_fields_at_their_defaults() {
    let explicit = json!({"version":1,"density":1.0,"receive":true,"side":"front"});
    for light in LIGHTS {
        validate(&json!({light:{},"LightmapStatic":explicit})).unwrap();
        for mark in [
            json!({"density":2.0}),
            json!({"receive":false}),
            json!({"side":"back"}),
        ] {
            let (code, message) = rejection(&json!({light:{},"LightmapStatic":mark}));
            assert_eq!(code, "scene.component.invalid", "{light} {mark}");
            assert!(message.contains("density, receive and side"), "{message}");
            // With a mesh beside the light the fields describe that mesh.
            let mut both = marked_mesh(&mark);
            both[light] = json!({});
            validate(&both).unwrap();
        }
    }
}

#[test]
fn a_spawned_mark_reaches_the_scene_snapshot_unchanged() {
    let (_dir, runtime) = runtime(&json!([
        entity("camera", &json!({"Camera3D":{}})),
        entity(
            "wall",
            &marked_mesh(&json!({"density":0.5,"receive":false,"side":"back"}))
        ),
        entity("lamp", &json!({"PointLight":{},"LightmapStatic":{}})),
        entity("crate", &json!({"MeshRenderer":{"mesh":"quad"}})),
    ]));
    let saved = runtime.try_snapshot().unwrap().scene;
    let mark = |id: &str| {
        let entity = saved.entities.iter().find(|e| e.id == id).unwrap();
        entity.components.lightmap_static.clone()
    };
    assert_eq!(
        mark("wall"),
        Some(LightmapStatic {
            version: 1,
            density: 0.5,
            receive: false,
            side: LightmapSide::Back,
            bake: LightBake::Indirect,
        })
    );
    assert_eq!(mark("lamp"), Some(LightmapStatic::default()));
    assert_eq!(mark("crate"), None);
}

#[test]
fn the_mark_does_not_change_the_frame_and_is_not_saved_when_absent() {
    let load = |components: &Value| {
        runtime(&json!([
            // Away from the wall: a mesh in the plane of the camera is culled.
            entity(
                "camera",
                &json!({"Transform":{"position":[0,0,4]},"Camera3D":{}})
            ),
            entity("wall", components)
        ]))
    };
    let (_plain_dir, plain) = load(&json!({"MeshRenderer":{"mesh":"quad"}}));
    let mark = json!({"density":4.0,"receive":false,"side":"back"});
    let (_marked_dir, marked) = load(&marked_mesh(&mark));
    let plain_frame = plain.extract_scene_frame().unwrap();
    let marked_frame = marked.extract_scene_frame().unwrap();
    assert_eq!(plain_frame.meshes.len(), 1);
    assert_eq!(marked_frame.meshes.len(), 1);
    // `MeshDraw3D` has no `PartialEq`; its `Debug` text covers every field, including the mesh.
    assert_eq!(
        format!("{:?}", plain_frame.meshes[0]),
        format!("{:?}", marked_frame.meshes[0])
    );
    assert!(marked_frame.mesh_options.is_empty() && plain_frame.mesh_options.is_empty());
    let saved = serde_json::to_string(&plain.try_snapshot().unwrap().scene).unwrap();
    assert!(!saved.contains("LightmapStatic"), "{saved}");
}

#[test]
fn the_schema_is_closed_and_its_defaults_are_the_component_s() {
    let doc = engine_project::schema::component_docs()
        .into_iter()
        .find(|d| d.name == "LightmapStatic")
        .unwrap();
    assert!(engine_project::COMPONENT_NAMES.contains(&"LightmapStatic"));
    assert_eq!(doc.schema["additionalProperties"], false);
    let defaults: serde_json::Map<_, _> = doc.schema["properties"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, schema)| {
            assert!(schema["description"].is_string(), "{name} described");
            (name.clone(), schema["default"].clone())
        })
        .collect();
    assert_eq!(
        Value::from(defaults),
        serde_json::to_value(LightmapStatic::default()).unwrap()
    );
    let example: LightmapStatic = serde_json::from_value(doc.example).unwrap();
    example.validate().unwrap();
}
