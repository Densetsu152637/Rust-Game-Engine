//! `engine project unwrap-uv2`: the new mesh asset, what it refuses, and the conditions under
//! which its dependency was approved.
#![cfg(feature = "lightmap")]

#[path = "support/lightmap.rs"]
mod support;

use engine_lightmap::{
    BakeInput, BakeInstance, BakeMaterial, BakeMesh, BakeReceiver, BakeSettings, BakeSide, Sky,
    plan,
};
use engine_project::content::{Mesh, Vertex, load_mesh};
use engine_tooling::lightmap::{LightmapToolError, UnwrapReport, unwrap_uv2};
use serde_json::{Value, json};
use std::f32::consts::{PI, TAU};
use std::fs;
use std::path::Path;
use std::process::Command;
use support::{Start, TestProject};

const OUTPUT: &str = "panel-uv2";

/// Attributes that differ from vertex to vertex, so that a mix-up is seen.
fn vertex(position: [f32; 3], index: usize) -> Vertex {
    let share = (index % 97) as f32 / 97.0;
    Vertex {
        position,
        uv: [share, 1.0 - share],
        color: [share, 0.25, 1.0 - share, 0.5],
    }
}

fn mesh(positions: &[[f32; 3]], normals: Vec<[f32; 3]>, indices: Vec<u32>) -> Mesh {
    let vertices = positions.iter().enumerate();
    Mesh {
        normals,
        uv2: Vec::new(),
        vertices: vertices.map(|(index, &p)| vertex(p, index)).collect(),
        indices,
    }
}

/// A cube of 2 m with four vertices per side.
fn cube() -> Mesh {
    let (mut positions, mut normals, mut indices) = (Vec::new(), Vec::new(), Vec::new());
    for axis in 0..3 {
        for sign in [-1.0, 1.0] {
            let first = positions.len() as u32;
            for [u, v] in [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]] {
                let mut position = [0.0; 3];
                position[axis] = sign;
                // The mirrored side turns the other way.
                position[(axis + 1) % 3] = u * sign;
                position[(axis + 2) % 3] = v;
                positions.push(position);
                let mut normal = [0.0; 3];
                normal[axis] = sign;
                normals.push(normal);
            }
            indices.extend([0, 1, 2, 0, 2, 3].map(|corner| first + corner));
        }
    }
    mesh(&positions, normals, indices)
}

/// A sphere of 1 m radius with `2 * slices * stacks` triangles. The two of each slice that lie in
/// a pole have two corners in one point.
fn sphere(slices: u32, stacks: u32) -> Mesh {
    let mut positions = Vec::new();
    for stack in 0..=stacks {
        let down = PI * stack as f32 / stacks as f32;
        for slice in 0..=slices {
            // The seam closes exactly, and all vertices of a pole are one point.
            let around = TAU * (slice % slices) as f32 / slices as f32;
            positions.push(match stack {
                0 => [0.0, 1.0, 0.0],
                _ if stack == stacks => [0.0, -1.0, 0.0],
                _ => [
                    down.sin() * around.cos(),
                    down.cos(),
                    down.sin() * around.sin(),
                ],
            });
        }
    }
    let row = slices + 1;
    let quads = (0..stacks).flat_map(|stack| (0..slices).map(move |slice| stack * row + slice));
    let indices = quads.flat_map(|a| [a, a + 1, a + row, a + 1, a + row + 1, a + row]);
    let indices = indices.collect();
    mesh(&positions, positions.clone(), indices)
}

/// A flat disc of slivers around one vertex.
fn fan(triangles: u32) -> Mesh {
    let rim = (0..triangles).map(|index| {
        let around = TAU * index as f32 / triangles as f32;
        [around.cos(), 0.0, around.sin()]
    });
    let positions: Vec<[f32; 3]> = [[0.0; 3]].into_iter().chain(rim).collect();
    let indices = (0..triangles).flat_map(|index| [0, 1 + index, 1 + (index + 1) % triangles]);
    mesh(&positions, Vec::new(), indices.collect())
}

/// A panel of 1 m and beside it a triangle that is 1 micrometre thin and starts at `x`.
fn panel_with_sliver(x: f32) -> Mesh {
    let positions = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [x, 0.0, 0.0],
        [x + 0.5, 0.0, 0.0],
        [x + 0.5, 1e-6, 0.0],
    ];
    mesh(&positions, Vec::new(), vec![0, 1, 2, 0, 2, 3, 4, 5, 6])
}

/// A project whose asset `panel` is `mesh`.
fn project(mesh: &Mesh) -> TestProject {
    let project = TestProject::new(Start::Empty);
    project.write("panel.json", &serde_json::to_vec(mesh).unwrap());
    project
}

fn unwrap(project: &TestProject) -> Result<UnwrapReport, LightmapToolError> {
    unwrap_uv2(&project.manifest(), "panel", OUTPUT)
}

/// Checks that nothing but the lock is written, and returns the error.
fn refusal(project: &TestProject) -> LightmapToolError {
    let before = project.files();
    let error = unwrap(project).unwrap_err();
    assert_eq!(project.files(), before);
    error
}

/// Lays the mesh out for a bake with the default settings, as `engine project lightmaps` does.
fn assert_bakeable(mesh: &Mesh) {
    let input = BakeInput {
        meshes: vec![BakeMesh {
            positions: mesh.vertices.iter().map(|v| v.position).collect(),
            normals: mesh.normals.clone(),
            uv: mesh.vertices.iter().map(|v| v.uv).collect(),
            uv2: mesh.uv2.clone(),
            colors: vec![[1.0; 3]; mesh.vertices.len()],
            indices: mesh.indices.clone(),
        }],
        textures: Vec::new(),
        instances: vec![BakeInstance {
            entity: "panel".to_owned(),
            mesh: 0,
            world_from_local: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            material: BakeMaterial {
                tint: [1.0; 3],
                base_color: None,
                metallic: 0.0,
                metallic_roughness: None,
                unlit: false,
                cast_shadows: true,
            },
            receiver: Some(BakeReceiver {
                density: 1.0,
                side: BakeSide::Front,
                seed: 0,
            }),
        }],
        lights: Vec::new(),
        sky: Sky::None,
    };
    let plan = plan(&input, &BakeSettings::default(), 1 << 24).unwrap();
    // A warning would mean that charts lie less than 2 texels apart.
    assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
}

/// Checks that `copy` is `source` with other vertex numbers and a second UV set.
fn assert_same_surface(source: &Mesh, copy: &Mesh) {
    assert_eq!(copy.indices.len(), source.indices.len());
    assert_eq!(copy.uv2.len(), copy.vertices.len());
    assert_eq!(copy.normals.is_empty(), source.normals.is_empty());
    for (&new, &old) in copy.indices.iter().zip(&source.indices) {
        let (new, old) = (new as usize, old as usize);
        assert_eq!(copy.vertices[new], source.vertices[old]);
        assert_eq!(copy.normals.get(new), source.normals.get(old));
    }
}

/// Unwraps `source` in two projects and checks everything that holds for any mesh.
fn unwrap_twice(source: &Mesh) -> (UnwrapReport, Mesh) {
    let [first, second] = [project(source), project(source)];
    let before = first.files();
    let report = unwrap(&first).unwrap();
    assert_eq!(unwrap(&second).unwrap(), report);
    let mut files = first.files();
    assert_eq!(second.files(), files, "two runs give identical files");

    let copy = load_mesh(&first.root().join(&report.path)).unwrap();
    assert_same_surface(source, &copy);
    assert_bakeable(&copy);
    assert_eq!(report.asset, OUTPUT);
    assert_eq!(report.source, "panel");
    assert_eq!(report.triangles, source.indices.len() / 3);
    assert_eq!(report.source_vertices, source.vertices.len());
    assert_eq!(report.vertices, copy.vertices.len());

    // The mesh is new and the manifest names it. Every other file is the same.
    assert!(files.remove(&report.path).is_some());
    let manifest: Value = serde_json::from_slice(&files["project.json"]).unwrap();
    let assets = manifest["assets"].as_array().unwrap();
    let asset = json!({"id": OUTPUT, "kind": "mesh", "path": report.path});
    assert_eq!(assets.last(), Some(&asset));
    files.insert("project.json".to_owned(), before["project.json"].clone());
    assert_eq!(files, before);
    first.load();
    (report, copy)
}

/// Runs `engine project unwrap-uv2` and returns its exit code and envelope.
fn engine(arguments: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["project", "unwrap-uv2"])
        .args(arguments)
        .output()
        .unwrap();
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "project unwrap-uv2");
    assert_eq!(envelope["ok"], output.status.success());
    (output.status.code().unwrap(), envelope["result"].clone())
}

#[test]
fn a_cube_keeps_its_proportions() {
    let (report, copy) = unwrap_twice(&cube());
    assert_eq!(report.flat_triangles, 0);
    // The sides are flat, so every edge has the same scale in the UV plane, along both axes. That
    // fails when the width and height of the cropped page are mixed up.
    let mut scales = Vec::new();
    for corners in copy.indices.as_chunks::<3>().0 {
        for (from, to) in [(0, 1), (1, 2), (2, 0)] {
            let [from, to] = [corners[from] as usize, corners[to] as usize];
            let length = |a: &[f32], b: &[f32]| {
                let squares = a.iter().zip(b).map(|(a, b)| (a - b) * (a - b));
                squares.sum::<f32>().sqrt()
            };
            let world = length(&copy.vertices[from].position, &copy.vertices[to].position);
            scales.push(length(&copy.uv2[from], &copy.uv2[to]) / world);
        }
    }
    let [least, most] = [f32::min, f32::max].map(|pick| scales.iter().copied().reduce(pick));
    let (least, most) = (least.unwrap(), most.unwrap());
    assert!(least > 0.0 && most / least < 1.001, "{least} to {most}");
}

#[test]
fn a_sphere_is_unwrapped_and_its_flat_triangles_are_counted() {
    let (report, _) = unwrap_twice(&sphere(32, 16));
    assert_eq!(report.triangles, 1024);
    assert_eq!(report.flat_triangles, 64, "two in each slice, at the poles");
}

/// The unwrapper needs about 5 s for this mesh when it is optimised, as the dev profile makes it.
#[test]
fn a_mesh_of_100_000_triangles_is_unwrapped() {
    let (report, _) = unwrap_twice(&sphere(320, 160));
    assert_eq!(report.triangles, 102_400);
    assert_eq!(report.flat_triangles, 640);
}

#[test]
fn a_fan_of_slivers_is_unwrapped() {
    let (report, _) = unwrap_twice(&fan(1000));
    assert_eq!(report.triangles, 1000);
}

#[test]
fn a_mesh_over_a_limit_is_refused() {
    let mut large = cube();
    large.indices = [0, 1, 2].repeat(200_001);
    let error = refusal(&project(&large));
    assert_eq!(error.code(), "lightmap.unwrap.limit");
    assert!(error.to_string().contains("200001"), "{error}");

    let error = refusal(&project(&fan(4097)));
    assert_eq!(error.code(), "lightmap.unwrap.limit");
    assert!(error.to_string().contains("4097"), "{error}");
}

#[test]
fn a_thin_triangle_needs_a_neighbour() {
    // At the corner of the panel it takes the light of that corner.
    let (report, _) = unwrap_twice(&panel_with_sliver(1.0));
    assert_eq!(report.flat_triangles, 1);
    // Alone it has no place, and the baker would refuse the mesh.
    let error = refusal(&project(&panel_with_sliver(5.0)));
    assert_eq!(error.code(), "lightmap.unwrap.degenerate");
    assert!(error.to_string().contains("1 of 3 triangles"), "{error}");
}

#[test]
fn a_mesh_without_area_is_refused() {
    let line = [[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
    let error = refusal(&project(&mesh(&line, Vec::new(), vec![0, 1, 2])));
    assert_eq!(error.code(), "lightmap.unwrap.degenerate");
}

#[test]
fn an_output_id_that_cannot_be_used_is_refused() {
    let project = project(&cube());
    let before = project.files();
    for (id, code) in [
        ("panel", "lightmap.unwrap.exists"),
        ("", "lightmap.unwrap.id"),
        ("@mod/panel", "lightmap.unwrap.id"),
        ("a\nb", "lightmap.unwrap.id"),
    ] {
        let error = unwrap_uv2(&project.manifest(), "panel", id).unwrap_err();
        assert_eq!(error.code(), code, "{id:?}");
    }
    let error = unwrap_uv2(&project.manifest(), "missing", OUTPUT).unwrap_err();
    assert_eq!(error.code(), "project.asset.unknown");
    assert_eq!(project.files(), before);
    let lock = project.root().join(".lightmap-bake.lock");
    assert!(!lock.exists(), "not even the lock is written");
}

#[test]
fn a_file_that_another_asset_owns_is_refused() {
    let project = project(&cube());
    let report = unwrap(&project).unwrap();
    // The bytes are those of the new mesh, so only the manifest tells it from an interrupted run.
    // The loader resolves the path and ignores its case, so another spelling is the same file.
    for path in [report.path.clone(), format!("./{}", report.path)] {
        project.edit("project.json", |manifest| {
            let asset = manifest["assets"].as_array_mut().unwrap().last_mut();
            *asset.unwrap() = json!({"id": "panel-lm", "kind": "mesh", "path": path});
        });
        project.load();
        let error = refusal(&project);
        assert_eq!(error.code(), "lightmap.unwrap.exists", "{path}");
        assert!(error.to_string().contains("panel-lm"), "{error}");
        project.load();
    }
}

#[test]
fn data_that_the_copy_would_lose_is_refused() {
    let project = project(&cube());
    let plain = project.files();
    for edit in [
        |mesh: &mut Value| mesh["morph_targets"] = json!([]),
        |mesh: &mut Value| mesh["vertices"][0]["joints"] = json!([0, 0, 0, 0]),
    ] {
        project.write("panel.json", &plain["panel.json"]);
        project.edit("panel.json", edit);
        assert_eq!(refusal(&project).code(), "lightmap.unwrap.unsupported");
    }
}

#[test]
fn a_text_mesh_becomes_a_json_mesh() {
    let project = TestProject::new(Start::Empty);
    let text = "CGMESH 1\nvertex 0 0 0 0 1\nvertex 1 0 0 1 1\nvertex 0 1 0 0 0\n";
    project.write("panel.json", text.as_bytes());
    let source = load_mesh(&project.root().join("panel.json")).unwrap();
    let report = unwrap(&project).unwrap();
    let copy = load_mesh(&project.root().join(&report.path)).unwrap();
    assert_same_surface(&source, &copy);
    assert_bakeable(&copy);
}

#[test]
fn the_command_makes_a_mesh_that_can_be_baked() {
    let project = project(&cube());
    let manifest = project.manifest();
    let manifest = manifest.to_str().unwrap();
    let (code, result) = engine(&[manifest, "panel", "--output-id", OUTPUT]);
    assert_eq!(code, 0, "{result}");
    assert_eq!(result["asset"], OUTPUT);
    assert_eq!(result["triangles"], 12);

    let written = project.files();
    let (code, result) = engine(&[manifest, "panel", "--output-id", OUTPUT]);
    assert_eq!(code, 1);
    assert_eq!(result["diagnostics"][0]["code"], "lightmap.unwrap.exists");
    assert_eq!(project.files(), written);
    for arguments in [
        &[manifest, "panel"][..],
        &[manifest, "--output-id", "x"],
        &[manifest, "panel", "--output-id", "x", "--force", "y"],
    ] {
        assert_eq!(engine(arguments).0, 2, "{arguments:?}");
    }

    project.edit_entity("floor", |floor| {
        floor["MeshRenderer"]["mesh"] = json!(OUTPUT);
        floor["LightmapStatic"] = json!({});
    });
    let bake = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["project", "lightmaps", manifest, "--preset", "draft"])
        .output()
        .unwrap();
    assert!(
        bake.status.success(),
        "{}",
        String::from_utf8_lossy(&bake.stdout)
    );
}

/// The approval covers one version, without its optional features, in this crate only.
#[test]
fn the_unwrapper_is_pinned_and_stays_out_of_games() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut users = Vec::new();
    for entry in fs::read_dir(crates).unwrap() {
        let directory = entry.unwrap();
        let Ok(manifest) = fs::read_to_string(directory.path().join("Cargo.toml")) else {
            continue;
        };
        if manifest.contains("uvunwrap") {
            users.push(directory.file_name().into_string().unwrap());
        }
    }
    assert_eq!(users, ["engine-tooling"]);

    let read = |path: &Path| -> toml::Value {
        let text = fs::read_to_string(path).unwrap();
        toml::from_str(&text).unwrap()
    };
    let manifest = read(&crates.join("engine-tooling/Cargo.toml"));
    let dependency = &manifest["dependencies"]["uvunwrap"];
    assert_eq!(dependency["version"].as_str(), Some("=0.3.0"));
    assert_eq!(dependency["default-features"].as_bool(), Some(false));
    assert!(dependency.get("features").is_none());
    // Games build this crate without its default feature `lightmap`.
    assert_eq!(dependency["optional"].as_bool(), Some(true));

    let lock = read(&crates.join("../Cargo.lock"));
    let packages = lock["package"].as_array().unwrap().iter();
    let packages: Vec<_> = packages
        .filter(|package| package["name"].as_str() == Some("uvunwrap"))
        .collect();
    assert_eq!(packages.len(), 1);
    assert_eq!(packages[0]["version"].as_str(), Some("0.3.0"));
    assert!(packages[0].get("dependencies").is_none());
}
