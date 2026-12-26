# Half-resolution cosmetic particles

For a scene with soft smoke, list its emitter IDs in the existing
`ParticleBudget.cosmetics` map and pass the budget to `ScenePipeline::set_particle_budget`.
Call `pipeline.set_half_resolution_particles(["smoke".to_owned()].into())?` to
request reduction for that ID. The default set is empty. Pass
`Default::default()` to clear it. Keep attack warnings, text and sparks out of
both lists. Overlay text does not enter this pass.

Budget selection still uses the full-size estimate, before grouping. Only
admitted soft alpha emitters with positive fade distance in both lists can
use a reduced layer. Hard, additive and protected draws, odd render dimensions,
a missing budget or missing `READ_ONLY_DEPTH_STENCIL` keep the original path.
A request survives budget changes. Inspect `particle_view_report` for
`half_resolution`, `resolution_fallbacks` and `composites`. Fallback counts
include only requested draws that survived budget selection.

Each consecutive group clears one reusable RGBA16F layer at half width
and height (two bytes per full-size pixel). The fragment stage tests depth
and evaluates soft fade at the lower right full-size texel of each block.
The full-size composite blends premultiplied colour over the scene, rejecting
taps behind nearer opaque surfaces and weighting surviving taps by depth
agreement and bilinear distance. Thin features without a surviving tap keep
the original scene pixel. Slopes and thin silhouettes may lose some smoke.
Interleaving sharp and reduced draws preserves order but adds composites.
Depth, sorting, collisions, simulation and pool limits stay unchanged.

## Reproduce

These commands are unverified. No GPU measurements or speedup claims accompany
this change. The first two commands need no GPU. The remaining commands need
a native wgpu adapter with read-only depth sampling. The ignored tests also
check that a sharp blue alpha draw between red and green smoke produces two
composites and the same centre pixel as full resolution.

```sh
cargo test --locked -p engine-render-pipeline --lib particles
cargo test --locked -p engine-render-pipeline --example opt_vfx_resolution
cargo test --locked -p engine-render-pipeline --example opt_vfx_resolution -- --ignored
cargo run --locked --release -p engine-render-pipeline --example opt_vfx_resolution
cargo run --locked --release -p engine-render-pipeline --example opt_vfx_resolution -- --full
```

The default replays four 128-square frames per run. The full version uses 60
1024-square frames. Both use seed 42, a fixed orthographic camera and moving
opaque body parts. Three profiles vary smoke radius, active fraction, emitter
count and ticks per frame. Each includes an additive spark burst and a red
warning. Before timing, each frame compares both draws of the same pools,
checks slots and counters, requires unchanged character and cue pixels and
limits mean absolute linear RGB error to 0.08 across both sides of the
four-connected silhouette. The JSON field `edge_mae` gives this error per frame.

Each JSON line follows the [replay protocol](timings.md). Save revision and
compiler alongside it. `work` counts projected quad sample centres with overlap
using live slot readback during validation. This estimates raster work before
depth rejection and fragment discards. Divide by output area for overdraw.
Add `candidate_composite_pixels` once per candidate frame. The timed digest
covers tick and spawn counters. Simulation and encoding include queue submission.
CPU totals include waits. GPU nanoseconds bracket particle sorting and drawing
between timestamped pass boundaries, including composition and marker overhead.
Without `TIMESTAMP_QUERY` the value is null. Allocator, resident and total GPU
memory counters are unavailable. Compare repeated ranges on the same adapter
and driver and treat overlapping ranges as inconclusive.
