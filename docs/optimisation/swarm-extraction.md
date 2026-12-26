# Retained rigid extraction

Call `runtime.set_rigid_extraction(true)` before extracting frames. The default
is off. Pass `false` to restore the existing changed-record rebuild path.
No scene migration, renderer option or adapter feature is required.

The runtime retains the local culling box alongside the world box. A transform
edit can update just the model and world box. Parented draws resolve the current
chain on every pass because an ancestor can lose a parent without a change tick.
This costs additional work in static hierarchies. All records take room for one
more optional box, even when the switch is off. Mesh and material edits,
component presence changes, volatile draws and resets still rebuild records.
The existing LOD union and custom shader culling rules apply.

Read `extraction_stats().copied` for full record builds and `changed` for all
updates. Both in-place and rebuilt records appear in `extraction_delta().upserted`.
After a successful camera extraction, `retained_world_bounds(entity)` returns
the world minimum and maximum, including for culled draws. Missing records
and draws without culling boxes return `None`.

## Reproduction

These CPU commands await hosted verification.

```sh
cargo test --locked -p engine-project --test runtime runtime_retained_extraction
cargo test --locked -p engine-project --example opt_swarm_extraction
cargo run --release --locked -p engine-project --example opt_swarm_extraction
cargo run --release --locked -p engine-project --example opt_swarm_extraction -- --full
cargo bench --locked -p engine-project --bench swarm_extraction
```

The smoke replay uses 200 agents for four frames. Full runs use 10,000
and 60,000 for 100 frames. Seed 7189 generates a field of triangles with
eight tints and a transparent subset. One third start outside the view.
Every frame moves one in 100 agents or every agent, with the first crossing
the frustum. Each replay compares from-scratch extraction to the enabled
path using ordered draw IDs, models, tints, transparency and all world boxes.
The integration tests compare entire frames across structural edits.

Follow the [replay protocol](timings.md) for host metadata and variation.
The JSON array holds one report per case. `extraction_p95_ns` follows
`replay.runs` order. Each frame's `work` counts rebuilt records.
Callback timings include motion and hashing. The extraction timer excludes
both. Use the separate Divan output for allocations per extraction on the
same fixture (`sparse` means 1%, `dense` means 100%). Replay allocation
and memory fields are unavailable. No GPU uploads or draw grouping are
measured at this CPU stage. No performance gain has been established.
