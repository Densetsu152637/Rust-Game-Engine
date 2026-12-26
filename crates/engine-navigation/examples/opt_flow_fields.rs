//! Headless routing replay. Pass --full for 10,000 and 60,000 queries per tick.

use engine_navigation::{FlowField, Grid, PathResult, SearchBudget};
use engine_replay::{Conditions, Sample, Variant, compare};
use serde::Serialize;
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

type Cell = [u32; 2];
const SEED: u64 = 147;
const GOALS: [Cell; 2] = [[15, 3], [15, 12]];
const FRAMES: usize = 6;

#[derive(Serialize)]
struct Routing {
    variant: Variant,
    frame: usize,
    update_ns: u128,
    queries_ns: u128,
    retained_bytes: usize,
    retained_buffers: usize,
}

fn fixture(count: usize) -> (Grid, Vec<Cell>) {
    let costs = (0..256)
        .map(|i| (i % 16 != 8).then_some(1 + (i * 31 + SEED as u32) % 5))
        .collect();
    let grid = Grid::new(16, 16, costs, true).expect("fixed valid grid");
    let mut seed = SEED;
    let starts = (0..count)
        .map(|_| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            [(seed >> 60) as u32, ((seed >> 48) % 16) as u32]
        })
        .collect();
    (grid, starts)
}

fn best_path(grid: &Grid, start: Cell) -> Option<(u64, Cell, Vec<Cell>)> {
    GOALS
        .into_iter()
        .filter_map(|goal| {
            let result = grid.find_path(start, goal, SearchBudget::default());
            match result.expect("fixture endpoints are in bounds") {
                PathResult::Reached { nodes, cost } => Some((cost, goal, nodes)),
                PathResult::Unreachable => None,
                PathResult::BudgetExceeded => panic!("256 cells fit the budget"),
            }
        })
        .min_by_key(|&(cost, goal, _)| (cost, goal[1], goal[0]))
}

fn query(grid: &Grid, field: Option<&FlowField<'_>>, starts: &[Cell]) -> (u64, usize, usize) {
    let mut hash = DefaultHasher::new();
    let mut paths = Vec::with_capacity(if field.is_none() { starts.len() } else { 0 });
    let mut bytes = field.map_or(0, FlowField::storage_bytes);
    let mut buffers = usize::from(field.is_some());
    for &start in starts {
        let route = match field {
            Some(field) => field
                .sample(start)
                .expect("fixture start is in bounds")
                .map(|step| (step.cost, step.goal)),
            None => best_path(grid, start).map(|(cost, goal, nodes)| {
                bytes += nodes.capacity() * size_of::<Cell>();
                buffers += 1;
                paths.push(nodes);
                (cost, goal)
            }),
        };
        start.hash(&mut hash);
        route.hash(&mut hash);
    }
    bytes += paths.capacity() * size_of::<Vec<Cell>>();
    buffers += usize::from(paths.capacity() != 0);
    std::hint::black_box(&paths);
    (hash.finish(), bytes, buffers)
}

fn replay(count: usize) -> Result<serde_json::Value, String> {
    let label = format!("16x16 weighted grid, door edits, two goals, {count} agents");
    let mut conditions = Conditions::new(&label, SEED, [0; 2], "none");
    conditions.device = std::env::var("REPLAY_CPU").ok();
    let records = RefCell::new(Vec::with_capacity(12 * FRAMES));
    let report = compare(conditions, FRAMES, |variant| {
        let (mut grid, starts) = fixture(count);
        let records = &records;
        move |frame| {
            let update = Instant::now();
            let door = [None, Some(1), Some(25)][frame % 3];
            grid.set_cost([8, 7], door).expect("valid door edit");
            let field = match variant {
                Variant::Baseline => None,
                Variant::Candidate => Some(
                    grid.flow_field(&GOALS, SearchBudget::default())
                        .expect("256 cells fit the budget"),
                ),
            };
            let update_ns = update.elapsed().as_nanos();
            let queries = Instant::now();
            let (state, retained_bytes, retained_buffers) = query(&grid, field.as_ref(), &starts);
            let queries_ns = queries.elapsed().as_nanos();
            records.borrow_mut().push(Routing {
                variant,
                frame,
                update_ns,
                queries_ns,
                retained_bytes,
                retained_buffers,
            });
            Sample {
                state,
                simulation_ns: u64::try_from(update_ns + queries_ns).ok(),
                work: Some(count as u64),
                ..Sample::default()
            }
        }
    })?;
    let records = records.into_inner();
    Ok(serde_json::json!({
        "replay": report,
        "routing": &records[2 * FRAMES..],
    }))
}

fn main() -> Result<(), String> {
    let sizes: &[usize] = if std::env::args().any(|arg| arg == "--full") {
        &[10_000, 60_000]
    } else {
        &[64]
    };
    let reports = sizes
        .iter()
        .copied()
        .map(replay)
        .collect::<Result<Vec<_>, _>>()?;
    println!("{}", serde_json::Value::Array(reports));
    Ok(())
}

#[test]
fn smoke_agrees_across_door_edits() {
    let report = replay(64).unwrap();
    assert_eq!(report["routing"].as_array().unwrap().len(), FRAMES * 10);
}
