use super::*;
use std::fs;
use std::path::PathBuf;
use tempfile::{TempDir, tempdir};

const MESH: &str = "CGMESH 1\nvertex 0 0 0 0 0\nvertex 1 0 0 0 0\nvertex 0 1 0 0 0";
const SCENE: &str = "cell.json";

fn fixture() -> (TempDir, TempDir, HlodProxy) {
    let project = tempdir().unwrap();
    let base = std::env::temp_dir().canonicalize().unwrap();
    let disk = tempfile::tempdir_in(base).unwrap();
    let proxy = HlodProxy {
        file: "building.mesh".into(),
        triangles: 1,
        source_triangles: 42,
        levels: vec![],
    };
    fs::write(project.path().join(&proxy.file), MESH).unwrap();
    fs::write(project.path().join(SCENE), "{}").unwrap();
    (project, disk, proxy)
}

fn load(cache: &mut ProxyCache, project: &TempDir, proxy: &HlodProxy) -> Arc<Mesh> {
    cache
        .load(project.path(), Path::new(SCENE), proxy, 0)
        .unwrap()
}

fn entry(disk: &TempDir) -> PathBuf {
    fs::read_dir(disk.path())
        .unwrap()
        .map(|item| item.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "hlod"))
        .unwrap()
}

#[test]
fn restart_reuses_all_channels_then_rechecks_each_revision() {
    let (project, disk, mut proxy) = fixture();
    let mut mesh = decode_mesh(MESH.as_bytes()).unwrap();
    mesh.uv2 = vec![[0.25, 0.5]; 3];
    mesh.normals = vec![[0.0, 0.0, 1.0]; 3];
    let path = project.path().join(&proxy.file);
    fs::write(&path, serde_json::to_vec(&mesh).unwrap()).unwrap();
    let open = || ProxyCache::new(disk.path(), 4096, 4096);
    let mut cold = open();
    let first = load(&mut cold, &project, &proxy);
    assert!(Arc::ptr_eq(&first, &load(&mut cold, &project, &proxy)));
    assert_eq!(cold.stats().ram_hits, 1);
    drop(cold);
    let mut warm = open();
    assert_eq!(*load(&mut warm, &project, &proxy), mesh);
    assert_eq!(warm.stats().disk_hits, 1);
    for scene in [
        r#"{"material":"red","translation":1}"#,
        r#"{"material":"tan","translation":1}"#,
        r#"{"material":"tan","translation":2}"#,
    ] {
        fs::write(project.path().join(SCENE), scene).unwrap();
        load(&mut warm, &project, &proxy);
    }
    proxy.source_triangles += 1;
    load(&mut warm, &project, &proxy);
    mesh.vertices[0].position[0] = 3.0;
    fs::write(&path, serde_json::to_vec(&mesh).unwrap()).unwrap();
    assert_eq!(*load(&mut warm, &project, &proxy), mesh);
    assert_eq!(warm.stats().parses, 5);
    fs::remove_file(path).unwrap();
    assert!(
        warm.load(project.path(), Path::new(SCENE), &proxy, 0)
            .is_err()
    );
}

#[test]
fn missing_corrupt_and_oversized_entries_fall_back_under_budget() {
    let (project, disk, mut proxy) = fixture();
    let mut cache = ProxyCache::new(disk.path(), 1, 200);
    let mesh = load(&mut cache, &project, &proxy);
    let path = entry(&disk);
    fs::write(&path, b"broken").unwrap();
    assert_eq!(load(&mut cache, &project, &proxy), mesh);
    fs::write(&path, [0; 201]).unwrap();
    assert_eq!(load(&mut cache, &project, &proxy), mesh);
    fs::remove_file(&path).unwrap();
    assert_eq!(load(&mut cache, &project, &proxy), mesh);
    assert_eq!(cache.stats().parses, 4);
    assert_eq!(cache.stats().retained_bytes, 0);
    proxy.source_triangles += 1;
    load(&mut cache, &project, &proxy);
    assert!(!path.exists());
    assert!(entry(&disk).metadata().unwrap().len() <= 200);
    fs::remove_file(project.path().join(SCENE)).unwrap();
    assert_eq!(load(&mut cache, &project, &proxy), mesh);
    assert_eq!(cache.stats().bypasses, 1);
}

#[test]
fn read_only_and_busy_storage_allow_source_loading() {
    let (project, disk, proxy) = fixture();
    let expected = decode_mesh(MESH.as_bytes()).unwrap();
    let original = disk.path().metadata().unwrap().permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(disk.path(), readonly).unwrap();
    let mut cache = ProxyCache::new(disk.path(), 0, 4096);
    fs::set_permissions(disk.path(), original).unwrap();
    assert!(!cache.disk_available());
    assert_eq!(*load(&mut cache, &project, &proxy), expected);
    let owner = ProxyCache::new(disk.path(), 0, 4096);
    assert!(owner.disk_available());
    let mut busy = ProxyCache::new(disk.path(), 0, 4096);
    assert!(!busy.disk_available());
    assert_eq!(*load(&mut busy, &project, &proxy), expected);
}

#[cfg(unix)]
#[test]
fn symlink_cannot_redirect_a_read_or_overwrite_an_external_file() {
    let (project, disk, proxy) = fixture();
    let mut cache = ProxyCache::new(disk.path(), 0, 4096);
    let mesh = load(&mut cache, &project, &proxy);
    let path = entry(&disk);
    let outside = project.path().join("outside");
    fs::rename(&path, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &path).unwrap();
    let before = fs::read(&outside).unwrap();
    assert_eq!(load(&mut cache, &project, &proxy), mesh);
    assert_eq!(cache.stats().disk_hits, 0);
    assert_eq!(fs::read(outside).unwrap(), before);
    assert!(path.is_symlink());
}

#[test]
fn ram_evicts_oldest_without_invalidating_live_geometry() {
    let (project, disk, mut proxy) = fixture();
    let budget = capacity(&decode_mesh(MESH.as_bytes()).unwrap());
    let mut cache = ProxyCache::new(disk.path(), budget, 0);
    let first = load(&mut cache, &project, &proxy);
    proxy.source_triangles += 1;
    load(&mut cache, &project, &proxy);
    proxy.source_triangles -= 1;
    let again = load(&mut cache, &project, &proxy);
    assert_eq!(first, again);
    assert!(!Arc::ptr_eq(&first, &again));
    assert_eq!(cache.stats().retained_bytes, budget);
    assert_eq!(cache.stats().parses, 3);
}

#[test]
fn binary_payload_checks_source_binding_indices_and_finite_values() {
    let mut mesh = decode_mesh(MESH.as_bytes()).unwrap();
    let key = blake3::hash(b"revision");
    let encoded = codec::encode(key, &mesh);
    assert!(codec::decode(blake3::hash(b"other"), &encoded).is_none());
    mesh.indices[0] = 3;
    assert!(codec::decode(key, &codec::encode(key, &mesh)).is_none());
    mesh.indices[0] = 0;
    mesh.vertices[0].position[0] = f32::NAN;
    assert!(codec::decode(key, &codec::encode(key, &mesh)).is_none());
}

#[cfg(unix)]
#[test]
fn trailing_separator_and_linked_ancestor_cannot_redirect_eviction() {
    let (project, disk, proxy) = fixture();
    let outside = project.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let sentinel = outside.join(format!("{}.hlod", "a".repeat(64)));
    fs::write(&sentinel, b"preserve").unwrap();
    let link = disk.path().join("link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let ancestor = disk.path().join("ancestor");
    std::os::unix::fs::symlink(project.path(), &ancestor).unwrap();
    for path in [link.join(""), link.join("."), ancestor.join("outside")] {
        let mut cache = ProxyCache::new(&path, 0, 1);
        assert!(!cache.disk_available());
        load(&mut cache, &project, &proxy);
        assert_eq!(fs::read(&sentinel).unwrap(), b"preserve");
        assert!(!outside.join(".hlod-lock").exists());
    }
}

#[cfg(unix)]
#[test]
fn replacing_the_path_does_not_redirect_an_open_cache() {
    let (project, disk, proxy) = fixture();
    let path = disk.path().join("store");
    let moved = disk.path().join("moved");
    fs::create_dir(&path).unwrap();
    let mut cache = ProxyCache::new(&path, 0, 200);
    assert!(cache.disk_available());
    fs::rename(&path, &moved).unwrap();
    std::os::unix::fs::symlink(project.path(), &path).unwrap();
    let sentinel = project.path().join(format!("{}.hlod", "b".repeat(64)));
    fs::write(&sentinel, [0; 201]).unwrap();
    let first = load(&mut cache, &project, &proxy);
    assert_eq!(load(&mut cache, &project, &proxy), first);
    assert_eq!(cache.stats().disk_hits, 1);
    assert_eq!(fs::read(sentinel).unwrap(), [0; 201]);
}

#[cfg(windows)]
fn create_junction(sandbox: &Path) {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    // Fixed relative operands keep temporary directory names out of cmd parsing.
    let mut child = Command::new("cmd.exe")
        .current_dir(sandbox)
        .args(["/D", "/C", "mklink", "/J", "junction", "outside"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let failure = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                assert!(status.success(), "mklink exited with {status}");
                return;
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => break "mklink timed out".to_owned(),
            Err(error) => break format!("mklink wait failed: {error}"),
        }
    };
    let killed = child.kill();
    let reaped = child.wait();
    panic!("{failure}, kill {killed:?}, wait {reaped:?}");
}

#[cfg(windows)]
#[test]
fn junction_cannot_redirect_cache_initialization_or_eviction() {
    let sandbox = tempdir().unwrap();
    let outside = sandbox.path().join("outside");
    let nested = outside.join("nested");
    fs::create_dir_all(&nested).unwrap();
    let sentinel = format!("{}.hlod", "c".repeat(64));
    for directory in [&outside, &nested] {
        fs::write(directory.join(&sentinel), b"preserve").unwrap();
    }
    create_junction(sandbox.path());
    let junction = sandbox.path().join("junction");
    let target = junction.canonicalize();
    let direct = ProxyCache::new(&junction, 0, 1).disk_available();
    let child = junction.join("nested");
    let ancestor = ProxyCache::new(&child, 0, 1).disk_available();
    fs::remove_dir(&junction).unwrap();
    assert_eq!(target.unwrap(), outside.canonicalize().unwrap());
    assert!(!direct && !ancestor);
    for directory in [&outside, &nested] {
        assert_eq!(fs::read(directory.join(&sentinel)).unwrap(), b"preserve");
        assert!(!directory.join(".hlod-lock").exists());
    }
}

#[cfg(windows)]
#[test]
fn windows_cache_pins_the_directory_until_drop() {
    let sandbox = tempdir().unwrap();
    let store = sandbox.path().join("store");
    let moved = sandbox.path().join("moved");
    fs::create_dir(&store).unwrap();
    let cache = ProxyCache::new(&store, 0, 4096);
    assert!(cache.disk_available());
    assert!(fs::rename(&store, &moved).is_err());
    assert!(store.is_dir());
    assert!(!moved.exists());
    drop(cache);
    fs::rename(&store, &moved).unwrap();
    assert!(moved.is_dir());
}
