# Streaming scene cells

For a native host, insert `engine_project::world::streaming::ParallelStreaming`
into the runtime world before ticking. Removing this resource returns to full
scans and serial background dispatch. Previously submitted reads can finish.
The `synchronous` component setting still performs inline reads in both modes.
Existing projects need no changes.

The indexed planner queries the sorted cell map by x range. It tests the
resulting cells against the exact box distance, including vertical distance
on XYZ grids. It also visits pinned and active cells outside the range so
teleports, hysteresis, disabled layers and eviction use the same rules as
the full scan. A wide query or a map concentrated at one x coordinate can
still visit every cell.

## Readers and cancellation

Each world creates readers lazily, one by default and up to four with
parallel streaming. Each reader accepts one outstanding task. The main
thread holds excess requests within the existing per-partition limits
(16 partitions, up to 64 jobs each). Disk reads and scene parsing happen
on readers. Failure to start a reader uses normal cell diagnostics and
retry backoff. Use synchronous mode on hosts without threads.

Pins and higher source priority come first. In parallel mode, admission,
dispatch and application all favour cells intersecting an active camera's
depth range, followed by distance and cell ID. Dispatch breaks any remaining
ties by partition name. Eviction ignores camera direction. This conservative
visibility estimate includes off-screen cells and tilted views of infinite columns. The planner never
excludes a cell based on the camera direction. The main thread applies
only a ready prefix of each partition's rank and cell ID order. A slow read
can delay later cells. The exact tick of completion still depends on I/O.

Cancelling a job drops its result slot. Readers check that the slot is
live before reading and before publishing. A read already inside
`load_scene` can finish and occupies its reader until then. Teleports,
forced replacements and partition removal never join readers. Explicit
`Runtime::stop` discards pending jobs and joins the pool, so shutdown can
wait for outstanding file operations.

## CPU comparison

The following commands await hosted validation. No GPU or adapter features
are required.

```sh
cargo test --locked -p engine-streaming -p engine-project-world
cargo test --locked -p engine-project --test world streaming::
cargo run --release --locked -p engine-streaming --example opt_world_workers
cargo run --release --locked -p engine-streaming --example opt_world_workers -- --full
```

The [replay protocol](timings.md) compares scan and indexed planning with
identical input and instant completions. Seed 48 sets the cell size estimates
and layer mix. The diagonal route toggles a building layer, teleports and
returns to the pinned start. Smoke uses 1,024 cells for 12 frames. Full uses
65,536 cells for 120 frames. The digest covers ordered transitions, bytes
and loaded IDs. Inspect `simulation_ns` for planning alone and `work` for
load and unload starts. Total CPU time also includes completion and hashing.
Allocation and memory counters are unavailable. Disk, cache, upload and
frame-stall costs require separate runtime measurements. No speedup has
been established.
