//! CPU smoke fixture comparing two traversal orders over identical particles.

use engine_replay::{Conditions, Sample, Variant, compare};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

const SEED: u64 = 42;

fn particle_state(positions: &[u64]) -> u64 {
    let mut hasher = DefaultHasher::new();
    positions.hash(&mut hasher);
    hasher.finish()
}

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
                state: particle_state(&positions),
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

#[test]
fn particle_order_contributes_even_at_a_word_width_apart() {
    let mut positions: Vec<_> = (0..4096).map(|i| i ^ SEED).collect();
    let reference = particle_state(&positions);
    positions.swap(0, 64);
    assert_ne!(reference, particle_state(&positions));
}
