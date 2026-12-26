# Profiling systems and comparing workloads

Call `app.set_callback_profiling(true)` before ticking. Register exclusive world
systems with `app.add_profiled_system(Stage::Update, "steer", steer)`. For a
parallel system, capture `let timer = app.callback_timings(Stage::Update);` in
a closure registered on that stage and call `timer.measure("steer", || steer(...))`.
The closure returns the original result. Existing uninstrumented Bevy systems
continue to contribute only to stage totals. The host boundary is automatically
labelled `post_update`, including on returned errors. This interval covers
the host closure passed to `tick_with_post_update` or `tick_update`. In the
project runtime that closure runs `step_services`. Script `on_update`
calls run separately outside these stages. Measure those calls manually at
their invocation site with a separate clock. Stage timers are inactive there.

Read `app.profile().frames[i].stages[j].callbacks` in recording order.
Intervals may overlap. Each stage retains its first 10,000 completed intervals
per invocation. Stage aggregates expose `last_callbacks` even for startup,
shutdown and returned render jobs. A job inherits the setting when lent.
The schema 1 JSON gains these fields. Frame retention and callback collection
are independent. Collection defaults to off. A disabled timer checks an
atomic flag and calls through without reading a clock, locking or allocating.

## CPU smoke check

Run `cargo run --release --locked -p engine-replay --example replay`.
The CPU replay evidence workflow saves the revision, compiler, host details
and JSON in the `cpu-replay` artifact. Set `REPLAY_CPU` to label the processor
outside CI. The example advances 4,096 particles in opposite traversal orders
for 120 frames. It hashes the complete ordered position slice with Rust's
`DefaultHasher` for within-run checks. The digest is not a stable identifier
across compiler versions. The fixture exercises the protocol only. It cannot establish a speedup
for an engine workload or GPU.

## Workload adapters

Add `engine-replay.workspace = true` under dev-dependencies. Follow
[the example](../../crates/engine-replay/examples/replay.rs). Use identical
device, driver, build flags, seed, path, resolution and workload settings.
Fill in `Conditions.device` and `Conditions.driver` where known. Record the
compiler and revision alongside the report. Recreate the fixture on each
reset and supply a deterministic per-frame state digest. Validate image
tolerances separately for approximate algorithms. Any digest mismatch
invalidates the entire comparison.

The runner discards one warmup pair, then alternates five baseline and
candidate pairs of 1 to 10,000 frames each. CPU time includes the frame
callback, validation digest and any waits. Supply GPU query durations only
for the corresponding frame. Sampling and digest overhead can obscure small
differences. Leave unavailable values as `None` (JSON `null`), including
allocation counts without allocator instrumentation. Memory peaks are maxima
of complete per-frame sample sets and can miss between-frame spikes.

Inspect each run's sample count and nearest-rank CPU median, p95 and p99
in nanoseconds. Compare their minimum-to-maximum ranges across runs and
check simulation, extraction, encoding, audio, GPU, work, allocations and
upload counters in the raw frames. Report overlapping ranges as inconclusive.
The runner never selects an implementation automatically.
