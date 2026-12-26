//! Replay a base-level texture request with a known package generation.
use engine_project_core::Project;
use engine_project_core::content::graphics::{Pack, Stream, WINDOW, cook};
use engine_project_core::content::load_texture;
use engine_replay::{Conditions, Sample, Variant, compare};
use std::fs;
use std::time::Instant;

const SEED: u64 = 37;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let full = std::env::args().any(|arg| arg == "--full");
    let side = if full { 4096 } else { 256 };
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let path = root.join("texture.png");
    image::RgbaImage::from_fn(side, side, |x, y| {
        image::Rgba([x as u8, y as u8, (x ^ y) as u8 ^ SEED as u8, 255])
    })
    .save(&path)?;
    fs::write(
        root.join("scene.json"),
        r#"{"schema":1,"scene_id":"scene","entities":[]}"#,
    )?;
    fs::write(
        root.join("project.json"),
        r#"{"schema":1,"name":"bench","startup_scene":"scene.json","assets":[
            {"id":"base","path":"texture.png","kind":"texture"}
        ]}"#,
    )?;
    let project = Project::load(root.join("project.json"))?;
    cook(&project, "base")?;
    let digest = Pack::open(&project, "base")?.digest();
    let mut conditions = Conditions::new("PNG vs base ranges", SEED, [side; 2], "none");
    conditions.device = std::env::var("REPLAY_CPU").ok();
    let report = compare(conditions, 5, |variant| {
        let mut staging = vec![0; WINDOW];
        let project = &project;
        let path = &path;
        move |_| {
            let start = Instant::now();
            let mut hash = blake3::Hasher::new();
            let work = match variant {
                Variant::Baseline => {
                    let texture = load_texture(path).expect("validated fixture");
                    hash.update(&texture.pixels);
                    1
                }
                Variant::Candidate => {
                    let mut pack = Pack::open_known(project, "base", digest).expect("cooked pack");
                    let mut reads = 0;
                    for i in 0..pack.chunks().len() {
                        if matches!(pack.chunks()[i].stream, Stream::Mip { level: 0, .. }) {
                            hash.update(pack.read(i, &mut staging).expect("valid range"));
                            reads += 1;
                        }
                    }
                    reads
                }
            };
            Sample {
                state: u64::from_le_bytes(hash.finalize().as_bytes()[..8].try_into().unwrap()),
                extraction_ns: u64::try_from(start.elapsed().as_nanos()).ok(),
                work: Some(work),
                upload_bytes: Some(0),
                ..Sample::default()
            }
        }
    })?;
    println!("{}", report.json()?);
    Ok(())
}
