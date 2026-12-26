//! Compare full scans to indexed planning with identical deterministic completions.
use engine_replay::{Conditions, Sample, Variant, compare};
use engine_streaming::{CellId, CellKey, Grid, GridPlane, Layer, Limits, Source, Streamer};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

const SEED: u64 = 48;

fn fixture(side: i32) -> Result<(Streamer, Layer), Box<dyn std::error::Error>> {
    let grid = Grid::new(64.0, GridPlane::Xz)?;
    let limits = Limits {
        bytes_per_tick: 96 * 1024,
        ..Limits::default()
    };
    let mut world = Streamer::new(grid, limits);
    let props = world.layer("buildings")?;
    for x in 0..side {
        for z in 0..side {
            let key = CellKey([x, 0, z]);
            let n = (x * side + z) as u64;
            let size = (n * 7919 + SEED) % 60 + 4;
            let layer = if size.is_multiple_of(3) {
                props
            } else {
                Layer::DEFAULT
            };
            world.add_cell(CellId { key, layer }, size * 1024)?;
        }
    }
    let key = CellKey([0, 0, 0]);
    let layer = Layer::DEFAULT;
    world.pin(CellId { key, layer })?;
    Ok((world, props))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let full = std::env::args().any(|arg| arg == "--full");
    let (side, frames) = if full { (256, 120) } else { (32, 12) };
    let (template, props) = fixture(side)?;
    let label = format!("{} cells, full scan vs indexed planning", side * side);
    let mut conditions = Conditions::new(&label, SEED, [0; 2], "diagonal, teleport, return");
    conditions.device = std::env::var("REPLAY_CPU").ok();
    let report = compare(conditions, frames, |variant| {
        let mut world = template.clone();
        move |frame| {
            world.set_layer_enabled(props, frame < frames / 3 || frame >= frames / 2);
            let step = frame.min(frames - frame - 1);
            let x = 32.0 + 64.0 * (side as usize * step / frames) as f64;
            let z = if frame == frames / 2 { 0.0 } else { x };
            let source = Source {
                position: [x, 30.0, z],
                priority: 0,
                load_radius: 160.0,
                unload_radius: 256.0,
            };
            let start = Instant::now();
            let plan = match variant {
                Variant::Baseline => world.plan(&[source]),
                Variant::Candidate => world.plan_indexed(&[source]),
            };
            let elapsed = start.elapsed();
            let mut digest = DefaultHasher::new();
            plan.start_loads.hash(&mut digest);
            plan.start_unloads.hash(&mut digest);
            plan.cancel_loads.hash(&mut digest);
            plan.bytes.hash(&mut digest);
            for id in &plan.start_unloads {
                world.complete_unload(*id).expect("planned unload");
            }
            for id in &plan.start_loads {
                world.complete_load(*id).expect("planned load");
            }
            for id in world.loaded_cells() {
                id.hash(&mut digest);
            }
            Sample {
                state: digest.finish(),
                simulation_ns: u64::try_from(elapsed.as_nanos()).ok(),
                work: Some((plan.start_loads.len() + plan.start_unloads.len()) as u64),
                upload_bytes: Some(0),
                ..Sample::default()
            }
        }
    })?;
    println!("{}", report.json()?);
    Ok(())
}
