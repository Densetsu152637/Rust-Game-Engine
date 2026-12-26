use super::*;
use crate::content::{load_mesh, load_texture};
use std::fs;

const TRIANGLE: &str = "CGMESH 1\nvertex 0 0 0 0 0\nvertex 1 0 0 1 0\nvertex 0 1 0 0 1";

fn fixture() -> (tempfile::TempDir, Project) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("scene.json"),
        r#"{"schema":1,"scene_id":"scene","entities":[]}"#,
    )
    .unwrap();
    fs::write(
        root.join("project.json"),
        r#"{"schema":1,"name":"pack","startup_scene":"scene.json","assets":[
            {"id":"albedo","path":"a.png","kind":"texture"},
            {"id":"near","path":"near.json","kind":"mesh"}
        ]}"#,
    )
    .unwrap();
    let mut mesh = crate::content::loaders::decode_mesh(TRIANGLE.as_bytes()).unwrap();
    mesh.normals = vec![[0., 0., 1.]; 3];
    mesh.uv2 = vec![[0.25, 0.75]; 3];
    mesh.indices = [2, 1, 0].repeat(6000);
    fs::write(root.join("near.json"), serde_json::to_vec(&mesh).unwrap()).unwrap();
    image::RgbaImage::from_fn(257, 131, |x, y| image::Rgba([x as u8, y as u8, 13, 45]))
        .save(root.join("a.png"))
        .unwrap();
    let project = Project::load(root.join("project.json")).unwrap();
    (dir, project)
}

#[test]
fn every_mip_matches_center_sampling_and_upload_pitch_in_reverse_order() {
    let (_dir, project) = fixture();
    let original = load_texture(&project.resolve_asset("albedo").unwrap()).unwrap();
    cook(&project, "albedo").unwrap();
    let mut pack = Pack::open(&project, "albedo").unwrap();
    let mut staging = vec![0; WINDOW];
    let mut rows = [0; 9];
    for i in (0..pack.chunks().len()).rev() {
        let chunk = pack.chunks()[i];
        let Stream::Mip { level, size, pitch } = chunk.stream else {
            panic!()
        };
        assert_eq!(pitch, (size[0] * 4).next_multiple_of(256));
        let data = pack.read(i, &mut staging).unwrap();
        for (j, row) in data.chunks(pitch as usize).enumerate() {
            let y = chunk.offset / pitch + j as u32;
            let sy = (2 * y + 1) * original.height / (2 * size[1]);
            for x in 0..size[0] {
                let sx = (2 * x + 1) * original.width / (2 * size[0]);
                let start = ((sy * original.width + sx) * 4) as usize;
                let dst = x as usize * 4;
                assert_eq!(&row[dst..dst + 4], &original.pixels[start..start + 4]);
            }
            assert!(row[size[0] as usize * 4..].iter().all(|&b| b == 0));
            rows[level as usize] += 1;
        }
    }
    assert_eq!(rows, [131, 65, 32, 16, 8, 4, 2, 1, 1]);
}

#[test]
fn local_and_mounted_lods_match_the_original_vertex_and_index_streams() {
    let (dir, project) = fixture();
    let root = dir.path().join("lod");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("far.mesh"), TRIANGLE).unwrap();
    fs::write(
        root.join("content.json"),
        r#"{"schema":1,"assets":[{"id":"far","kind":"mesh","path":"far.mesh"}]}"#,
    )
    .unwrap();
    project
        .content_roots
        .register("lod", &root, dir.path())
        .unwrap();
    for id in ["near", "@lod/far"] {
        let mesh = load_mesh(&project.resolve_asset(id).unwrap()).unwrap();
        cook(&project, id).unwrap();
        let mut pack = Pack::open(&project, id).unwrap();
        let mut staging = vec![0; WINDOW];
        let mut bytes = Vec::new();
        for i in 0..pack.chunks().len() {
            bytes.extend_from_slice(pack.read(i, &mut staging).unwrap());
        }
        let mut expected = Vec::new();
        for (i, v) in mesh.vertices.iter().enumerate() {
            let normal = mesh.normals.get(i).copied().unwrap_or_default();
            expected.extend(v.position);
            expected.extend(v.uv);
            expected.extend(v.color);
            expected.extend(normal);
        }
        expected.extend(mesh.uv2.into_iter().flatten());
        let mut reference: Vec<_> = expected.into_iter().flat_map(f32::to_le_bytes).collect();
        reference.extend(mesh.indices.into_iter().flat_map(u32::to_le_bytes));
        assert_eq!(bytes, reference);
    }
    project.content_roots.unregister("lod");
    assert!(Pack::open(&project, "@lod/far").is_err());
}

#[test]
fn stale_missing_truncated_and_corrupt_packs_never_deliver_bad_ranges() {
    let (_dir, project) = fixture();
    let id = "near";
    let path = project.root.join(filename(id));
    assert!(Pack::open(&project, id).is_err());
    cook(&project, id).unwrap();
    assert!(cook(&project, id).is_err());
    assert!(Pack::open_known(&project, id, [0; 32]).is_err());
    let mut data = fs::read(&path).unwrap();
    data[32] ^= 1;
    fs::write(&path, &data).unwrap();
    assert!(Pack::open(&project, id).is_err());
    data[32] ^= 1;
    data[HEADER] ^= 1;
    fs::write(&path, &data).unwrap();
    let mut pack = Pack::open(&project, id).unwrap();
    let mut staging = vec![0; WINDOW];
    assert!(pack.read(usize::MAX, &mut staging).is_err());
    assert!(pack.read(1, &mut []).is_err());
    assert!(pack.read(0, &mut staging).is_err());
    assert!(pack.read(1, &mut staging).is_ok());
    drop(pack);
    data[HEADER] ^= 1;
    let last = data.len() - 1;
    data[last] ^= 1;
    fs::write(&path, &data).unwrap();
    assert!(Pack::open(&project, id).is_err());
    data[last] ^= 1;
    fs::write(&path, &data[..last]).unwrap();
    assert!(Pack::open(&project, id).is_err());
    fs::write(&path, &data).unwrap();
    fs::write(project.resolve_asset(id).unwrap(), TRIANGLE).unwrap();
    assert!(Pack::open(&project, id).is_err());
    assert!(load_mesh(&project.resolve_asset(id).unwrap()).is_ok());
}
