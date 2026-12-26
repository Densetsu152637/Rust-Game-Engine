//! CPU smoke fixture comparing two traversal orders over identical particles.

use engine_replay::{Conditions, Sample, Variant, compare};
use std::time::Instant;

const SEED: u64 = 42;

fn main() -> Result<(), String> {
    let mut conditions =
        Conditions::new("4096 particles, forward vs reverse", SEED, [0; 2], "none");
    conditions.device = std::env::var("REPLAY_CPU").ok();
    let report = compare(conditions, 120, |variant| {
        let mut positions: Vec<_> = (0..4096).map(|i| i ^ SEED).collect();
        move |frame| {
            let start = Instant::now();
            let advance = |x: &mut u64| *x = x.wrapping_mul(1664525).wrapping_add(frame as u64);
            match variant {
                Variant::Baseline => positions.iter_mut().for_each(advance),
                Variant::Candidate => positions.iter_mut().rev().for_each(advance),
            }
            let elapsed = start.elapsed();
            Sample {
                state: positions
                    .iter()
                    .fold(0_u64, |acc, x| acc.rotate_left(7) ^ x),
                simulation_ns: u64::try_from(elapsed.as_nanos()).ok(),
                work: Some(positions.len() as u64),
                upload_bytes: Some(0),
                ..Sample::default()
            }
        }
    })?;
    println!("{}", report.json().map_err(|error| error.to_string())?);
    Ok(())
}
