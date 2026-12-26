//! Allocation counts per extraction for the same swarm as the CPU replay.

#[path = "../examples/opt_swarm_extraction/fixture.rs"]
mod fixture;

use divan::{AllocProfiler, Bencher};
use engine_replay::Variant;
use fixture::Swarm;
use std::cell::RefCell;

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

fn main() {
    divan::main();
}

const SIZES: [usize; 3] = [200, 10_000, 60_000];

fn measure(bencher: Bencher<'_, '_>, count: usize, stride: usize, variant: Variant) {
    let swarm = RefCell::new(Swarm::new(count, variant));
    bencher
        .with_inputs(|| swarm.borrow_mut().advance(stride))
        .bench_local_values(|()| swarm.borrow().extract());
}

#[divan::bench(args = SIZES, sample_count = 100, sample_size = 1)]
fn full_sparse(bencher: Bencher<'_, '_>, count: usize) {
    measure(bencher, count, 100, Variant::Baseline);
}

#[divan::bench(args = SIZES, sample_count = 100, sample_size = 1)]
fn full_dense(bencher: Bencher<'_, '_>, count: usize) {
    measure(bencher, count, 1, Variant::Baseline);
}

#[divan::bench(args = SIZES, sample_count = 100, sample_size = 1)]
fn rigid_sparse(bencher: Bencher<'_, '_>, count: usize) {
    measure(bencher, count, 100, Variant::Candidate);
}

#[divan::bench(args = SIZES, sample_count = 100, sample_size = 1)]
fn rigid_dense(bencher: Bencher<'_, '_>, count: usize) {
    measure(bencher, count, 1, Variant::Candidate);
}
