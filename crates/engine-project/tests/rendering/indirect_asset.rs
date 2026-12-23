use engine_project::{
    Project, Runtime,
    indirect::{IndirectAsset, decode_rgb9e5, encode_rgb9e5, load_indirect_assets},
    world::coordinates,
};
use serde_json::json;
use std::{fs, sync::Arc};

fn project(face_value: f32) -> (tempfile::TempDir, serde_json::Value) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("scene.json"),
        serde_json::to_vec(&json!({
            "schema":1,"scene_id":"s","entities":[{
                "id":"camera","name":"camera","components":{
                    "Transform":{"position":[0,0,0]},
                    "Camera3D":{"lighting":{"indirect":"sky"}}
                }
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let faces: Vec<_> = (0..6)
        .map(|i| {
            let name = format!("face{i}.rgb32f");
            let bytes: Vec<u8> = (0..3).flat_map(|_| face_value.to_le_bytes()).collect();
            fs::write(dir.path().join(&name), bytes).unwrap();
            name
        })
        .collect();
    let descriptor = json!({
        "version":1,
        "environments":[{"edge":1,"diffuse":[[1.0,0.0,0.0],[0.0,0.0,0.0],[0.0,0.0,0.0],
            [0.0,0.0,0.0],[0.0,0.0,0.0],[0.0,0.0,0.0],[0.0,0.0,0.0],[0.0,0.0,0.0],[0.0,0.0,0.0]],
            "mips":[faces]}],
        "global":{"environment":0,"rotation":[0,0,0,1],"intensity":1},
        "probes":[{"id":"p","positionAbsolute":[999999999000.0,0.0,0.0],
            "scale":[1,1,1],"halfExtents":[2,2,2],"blendDistance":1,"priority":4,
            "lighting":{"environment":0,"rotation":[0,0,0,1],"intensity":1}}]
    });
    fs::write(
        dir.path().join("sky.json"),
        serde_json::to_vec(&descriptor).unwrap(),
    )
    .unwrap();
    fs::write(
        dir.path().join("project.json"),
        serde_json::to_vec(&json!({
            "schema":1,"name":"indirect-test","startup_scene":"scene.json",
            "assets":[{"id":"sky","path":"sky.json","kind":"indirect"}]
        }))
        .unwrap(),
    )
    .unwrap();
    (dir, descriptor)
}

#[test]
fn authored_faces_and_probe_metadata_load() {
    let (dir, _) = project(2.0);
    let project = Project::load(dir.path().join("project.json")).unwrap();
    let set = load_indirect_assets(&project)
        .unwrap()
        .remove("sky")
        .unwrap();
    assert_eq!(set.environments[0].mips[0][0].pixels, vec![[2.0; 3]]);
    assert_eq!(set.probes[0].position_absolute[0], 999999999000.0);
    assert_eq!(set.decoded_bytes, 72);
}

#[test]
fn authored_face_nonfinite_is_rejected() {
    let (dir, _) = project(f32::NAN);
    let error = Project::load(dir.path().join("project.json")).unwrap_err();
    assert!(error.to_string().contains("radiance"), "{error}");
}

#[test]
fn valid_outside_face_is_rejected_for_path_escape() {
    let (dir, mut descriptor) = project(1.0);
    let outside = tempfile::tempdir_in(dir.path().parent().unwrap()).unwrap();
    let bytes: Vec<u8> = (0..3).flat_map(|_| 1.0f32.to_le_bytes()).collect();
    fs::write(outside.path().join("escaped.rgb32f"), bytes).unwrap();
    let outside_name = outside.path().file_name().unwrap().to_str().unwrap();
    descriptor["environments"][0]["mips"][0][0] =
        json!(format!("../{outside_name}/escaped.rgb32f"));
    fs::write(
        dir.path().join("sky.json"),
        serde_json::to_vec(&descriptor).unwrap(),
    )
    .unwrap();
    let error = Project::load(dir.path().join("project.json")).unwrap_err();
    assert_eq!(error.diagnostics[0].code, "project.path.outside_root");
}

#[test]
fn missing_camera_reference_fails_project_validation() {
    let (dir, _) = project(1.0);
    let scene = dir.path().join("scene.json");
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&scene).unwrap()).unwrap();
    value["entities"][0]["components"]["Camera3D"]["lighting"]["indirect"] = json!("missing");
    fs::write(scene, serde_json::to_vec(&value).unwrap()).unwrap();
    let error = Project::load(dir.path().join("project.json")).unwrap_err();
    assert!(error.to_string().contains("missing"), "{error}");
}

#[test]
fn multiple_sets_load_and_camera_extracts_selected_set_with_applied_origin() {
    let (dir, _) = project(1.0);
    fs::copy(dir.path().join("sky.json"), dir.path().join("other.json")).unwrap();
    let manifest = dir.path().join("project.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    value["assets"].as_array_mut().unwrap().push(json!({
        "id":"other","path":"other.json","kind":"indirect"
    }));
    fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
    let project = Project::load(&manifest).unwrap();
    let sets = load_indirect_assets(&project).unwrap();
    assert_eq!(sets.len(), 2);
    assert_eq!(sets.values().map(|set| set.decoded_bytes).sum::<u64>(), 144);
    let mut runtime = Runtime::new(project).unwrap();
    runtime
        .app_mut()
        .world_mut()
        .resource_mut::<coordinates::WorldOrigin>()
        .offset = [999_999_998_000.0, 0.0, 0.0];
    runtime.start().unwrap();
    let frame = runtime.extract_scene_frame().unwrap();
    assert_eq!(frame.applied_origin[0], 999_999_998_000.0);
    assert_eq!(
        frame.indirect.unwrap().probes[0].position_absolute[0],
        999_999_999_000.0
    );
}

#[test]
fn aggregate_payload_budget_rejects_many_valid_sparse_faces_before_decoding() {
    let (dir, _) = project(1.0);
    let mut mips = Vec::new();
    for level in 0..9 {
        let edge = 256u64 >> level;
        let mut faces = Vec::new();
        for face in 0..6 {
            let name = format!("mip-{level}-face-{face}.rgb32f");
            fs::File::create(dir.path().join(&name))
                .unwrap()
                .set_len(edge * edge * 12)
                .unwrap();
            faces.push(name);
        }
        mips.push(faces);
    }
    let mut descriptor: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join("sky.json")).unwrap()).unwrap();
    descriptor["environments"][0]["edge"] = json!(256);
    descriptor["environments"][0]["mips"] = json!(mips);
    let mut assets = Vec::new();
    for i in 0..22 {
        let name = format!("set-{i}.json");
        fs::write(
            dir.path().join(&name),
            serde_json::to_vec(&descriptor).unwrap(),
        )
        .unwrap();
        assets.push(json!({"id":format!("set-{i}"),"path":name,"kind":"indirect"}));
    }
    let manifest = dir.path().join("project.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    value["assets"] = json!(assets);
    value["assets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"sky","path":"sky.json","kind":"indirect"}));
    fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
    let error = Project::load(&manifest).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("project payloads exceed 128 MiB"),
        "{error}"
    );
}

/// The set of [`project`] with `lightmaps`, whose files `write` creates.
fn with_lightmaps(
    lightmaps: serde_json::Value,
    write: impl Fn(&std::path::Path),
) -> engine_project::Result<Arc<IndirectAsset>> {
    let (dir, mut descriptor) = project(1.0);
    write(dir.path());
    descriptor["lightmaps"] = lightmaps;
    let text = serde_json::to_vec(&descriptor).unwrap();
    fs::write(dir.path().join("sky.json"), text).unwrap();
    let project = Project::load(dir.path().join("project.json"))?;
    Ok(load_indirect_assets(&project)?.remove("sky").unwrap())
}

#[test]
fn lightmaps_of_both_formats_load_and_count_what_they_hold() {
    // 2, 0.5, 0.25 is 256, 64 and 32 steps of 2^-7: exponent 17. The word is 0x88808100, and the
    // file holds its lowest byte first.
    let packed = [0x00, 0x81, 0x80, 0x88, 0xff, 0x01, 0x00, 0xf8];
    let float = [2.0_f32, 0.5, 0.25].map(f32::to_le_bytes).concat();
    let set = with_lightmaps(
        json!([
            {"size": [1, 1], "path": "a.rgb32f"},
            {"size": [2, 1], "path": "b.rgb9e5", "format": "rgb9e5"},
            {"size": [1, 1], "path": "a.rgb32f", "format": "rgb32f"}]),
        |root| {
            fs::write(root.join("a.rgb32f"), &float).unwrap();
            fs::write(root.join("b.rgb9e5"), packed).unwrap();
        },
    )
    .unwrap();
    for index in [0, 2] {
        assert_eq!(set.lightmaps[index].pixels, vec![[2.0, 0.5, 0.25]]);
        assert_eq!(set.lightmaps[index].rgb9e5, None);
    }
    let map = &set.lightmaps[1];
    assert_eq!((map.size, map.pixels.len()), ([2, 1], 0));
    let words = map.rgb9e5.as_ref().unwrap();
    assert_eq!(*words, [0x8880_8100, 0xf800_01ff]);
    assert_eq!(decode_rgb9e5(words[0]), [2.0, 0.5, 0.25]);
    assert_eq!(decode_rgb9e5(words[1]), [65_408.0, 0.0, 0.0]);
    assert_eq!(encode_rgb9e5([2.0, 0.5, 0.25]), Some(words[0]));
    // The six faces, then 12 and 8 bytes per RGB32F texel and 4 per RGB9E5 texel.
    assert_eq!(set.decoded_bytes, 72 + 2 * 12 + 2 * 4);
    assert_eq!(set.texture_bytes, 48 + 2 * 8 + 2 * 4);
}

#[test]
fn a_lightmap_with_a_wrong_format_or_length_is_refused() {
    let map = |format: &str| json!([{"size": [2, 1], "path": "map", "format": format}]);
    let refused = |format: &str, length: usize| {
        let bytes = vec![0_u8; length];
        let set = with_lightmaps(map(format), |root| {
            fs::write(root.join("map"), &bytes).unwrap();
        });
        set.unwrap_err().to_string()
    };
    for length in [0, 4, 7, 9, 24] {
        let message = refused("rgb9e5", length);
        assert!(message.contains("exactly 8 bytes"), "{message}");
        assert!(message.contains("RGB9E5"), "{message}");
    }
    assert!(refused("rgb32f", 8).contains("exactly 24 bytes"));
    for format in ["rgba16f", "RGB9E5", ""] {
        let message = refused(format, 8);
        assert!(
            message.contains("rgb32f") && message.contains("rgb9e5"),
            "{message}"
        );
    }
}

#[test]
fn the_budget_admits_three_times_the_texels_in_rgb9e5() {
    let load = |count: usize, format: &str, texel_bytes: u64| {
        let map = json!({"size": [2048, 2048], "path": "map", "format": format});
        with_lightmaps(json!(vec![map; count]), |root| {
            let file = fs::File::create(root.join("map")).unwrap();
            file.set_len(2048 * 2048 * texel_bytes).unwrap();
        })
    };
    let set = load(3, "rgb9e5", 4).unwrap();
    assert_eq!(set.decoded_bytes, 72 + 48 * 1024 * 1024);
    assert_eq!(set.texture_bytes, 48 + 48 * 1024 * 1024);
    // 144 MiB, and 128 MiB beside the faces and the BRDF table.
    for (count, format, texel_bytes) in [(3, "rgb32f", 12), (8, "rgb9e5", 4)] {
        let message = load(count, format, texel_bytes).unwrap_err().to_string();
        assert!(message.contains("128 MiB"), "{format}: {message}");
    }
}
