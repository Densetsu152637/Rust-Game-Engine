//! CPU proxy loading, including a separate process that populates the warm store.
use engine_project_core::content::{Mesh, Vertex};
use engine_project_world::world::streaming::ProxyCache;
use engine_replay::{Conditions, Sample, Variant, compare};
use engine_streaming::HlodProxy;
use serde_json::json;
use std::cell::RefCell;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const SEED: u64 = 73;
const RAM: u64 = 64 << 20;
const DISK: u64 = 128 << 20;

fn hill(cell: usize, side: usize) -> Mesh {
    let mut mesh = Mesh::default();
    for z in 0..=side {
        for x in 0..=side {
            let world_x = (cell * side + x) as f32;
            let y = (world_x * 0.05 + SEED as f32).sin() * (z as f32 * 0.08).cos();
            mesh.vertices.push(Vertex {
                position: [x as f32, y * 4.0, z as f32],
                uv: [x as f32 / side as f32, z as f32 / side as f32],
                color: [0.2, 0.55 + y * 0.1, 0.1, 1.0],
            });
            if z > 0 && x > 0 {
                let d = mesh.vertices.len() as u32 - 1;
                let b = d - side as u32 - 1;
                mesh.indices.extend([b - 1, d - 1, b, b, d - 1, d]);
            }
        }
    }
    mesh
}

fn proxy(cell: usize) -> HlodProxy {
    HlodProxy {
        file: format!("hill-{cell}.json"),
        triangles: 0,
        source_triangles: 0,
        levels: Vec::new(),
    }
}

fn scene(cell: usize) -> PathBuf {
    format!("scene-{cell}.json").into()
}

fn digest(mesh: &Mesh) -> u64 {
    let mut hash = blake3::Hasher::new();
    for vertex in &mesh.vertices {
        for n in vertex
            .position
            .iter()
            .chain(&vertex.uv)
            .chain(&vertex.color)
        {
            hash.update(&n.to_le_bytes());
        }
    }
    for index in &mesh.indices {
        hash.update(&index.to_le_bytes());
    }
    u64::from_le_bytes(hash.finalize().as_bytes()[..8].try_into().unwrap())
}

fn prime(root: &Path, cells: usize) {
    let mut cache = ProxyCache::new(&root.join("warm"), RAM, DISK);
    for i in 0..cells {
        cache.load(root, &scene(i), &proxy(i), 0).unwrap();
    }
    assert_eq!(cache.stats().bypasses, 0);
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let full = env::args_os().any(|arg| arg == "--full");
    let (cells, side) = if full { (32, 128) } else { (4, 16) };
    if let Some(path) = env::args_os().skip_while(|arg| arg != "--prime").nth(1) {
        prime(Path::new(&path), cells);
        return Ok(());
    }
    let project = tempfile::tempdir_in(env::temp_dir().canonicalize()?)?;
    let root = project.path();
    fs::create_dir(root.join("warm"))?;
    for i in 0..cells {
        let data = json!({"schema": 1, "scene_id": format!("hill-{i}"), "entities": []});
        fs::write(root.join(scene(i)), serde_json::to_vec(&data)?)?;
        let bytes = serde_json::to_vec(&hill(i, side))?;
        fs::write(root.join(proxy(i).file), bytes)?;
    }
    let mut child = Command::new(env::current_exe()?);
    if full {
        child.arg("--full");
    }
    let status = child.arg("--prime").arg(root).status()?;
    if !status.success() {
        return Err(format!("priming process failed: {status}").into());
    }
    let label = format!("{cells} hills, {side}x{side} quads, empty vs primed disk");
    let mut conditions = Conditions::new(&label, SEED, [0; 2], "out and back");
    conditions.device = env::var("REPLAY_CPU").ok();
    let counters = RefCell::new(Vec::new());
    let mut directories = Vec::new();
    let frames = cells * 2;
    let report = compare(conditions, frames, |variant| {
        let counters = &counters;
        directories.push(tempfile::tempdir_in(root).unwrap());
        let warm = root.join("warm");
        let directory = match variant {
            Variant::Baseline => directories.last().unwrap().path(),
            Variant::Candidate => &warm,
        };
        let mut cache = ProxyCache::new(directory, RAM, DISK);
        assert!(cache.disk_available());
        move |frame| {
            let i = frame.min(frames - frame - 1);
            let start = Instant::now();
            let mesh = cache.load(root, &scene(i), &proxy(i), 0).unwrap();
            let elapsed = start.elapsed();
            if frame + 1 == frames {
                let stats = cache.stats();
                match variant {
                    Variant::Baseline => assert_eq!(stats.parses, cells as u64),
                    Variant::Candidate => assert_eq!(stats.disk_hits, cells as u64),
                }
                counters.borrow_mut().push((variant, stats));
            }
            Sample {
                state: digest(&mesh),
                extraction_ns: u64::try_from(elapsed.as_nanos()).ok(),
                work: Some(mesh.indices.len() as u64 / 3),
                upload_bytes: Some(0),
                ..Sample::default()
            }
        }
    })?;
    let io = counters.into_inner();
    println!("{}", json!({"report": report, "io": &io[2..]}));
    Ok(())
}
