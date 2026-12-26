# Shadow culling and static atlas reuse

For hosts using `ScenePipeline`, call `set_shadow_culling(true)` and supply
`MeshVisibility` in mesh order to `render_view_with_visibility`. This is
independent of camera Hi-Z. The default is off. Restore ordinary rendering
with `set_shadow_culling(false)`.

Local bounds must enclose the shadow mesh and every selectable detail level.
Omit uncertain bounds. Each light face or cascade rejects a box only when
all eight corners lie outside the same clip plane with a numerical margin.
Invalid or absent bounds keep that instance. Surviving consecutive instances
share a draw with their original buffer offsets. Scattered survivors can
increase draw counts. Opaque instances with different shadow casting flags
use separate batches even when they share geometry and material.

A camera retains one submitted atlas. Reuse skips both clears and draws only
when the allocation, tile placements, shadow projections, ordered geometry
identities, transforms, cast flags and bounds match. Geometry references are
weak. Material shading, bias and filter changes that leave the depth projection
unchanged only affect receivers. Any miss redraws the whole atlas. A missing
metadata slice, writable geometry or a second active shadow writer uses
the ordinary path. `shadow_stats(view)`
reports the reason, cache hit and per-tile draw and instance counts after
submission. Always check the renderer's normal device error reporting.

## Reproduce the comparison

Commands are unverified pending hosted checks and a graphics adapter.

```sh
cargo test --locked -p engine-render-pipeline --lib shadow
cargo test --locked -p engine-render-pipeline --example opt_shadow_culling -- --ignored
cargo run --locked --release -p engine-render-pipeline --example opt_shadow_culling
cargo run --locked --release -p engine-render-pipeline --example opt_shadow_culling -- --full
```

The ignored hardware tests compare exact scene HDR pixels against ordinary
rendering and check counts, static hits and invalidation. The replacement
pillar must change the reference image. A failed prepass after a caster move
must leave the submitted report intact and force a redraw on retry.
Seed 73 generates
32 pillars and a floor at 160 x 90 for smoke or 512 pillars at 1280 x 720 for
full runs. Each nine-frame cycle holds still, moves a pillar, turns the sun,
repacks the atlas, crosses cascades, holds still, replaces shadow geometry
and drops metadata. Full runs repeat the cycle 20 times.

Follow the [replay protocol](timings.md). Standard output gives JSON with
image digests, work in shadow draws and GPU nanoseconds for the shadow stage.
Per-frame diagnostics on standard error include the warmup pair and give
`hit` and `tiles` as ordered [draw calls, instances] pairs. CPU samples include
readback, hashing, diagnostics collection and synchronization. Allocation,
memory and uninstrumented phase counters remain null. The benchmark requests
`TIMESTAMP_QUERY` and `TIMESTAMP_QUERY_INSIDE_ENCODERS` as optional features.
`set_shadow_timing(true)` returns false without them and GPU duration stays
null. `take_shadow_gpu_ns(view)` blocks and consumes the latest measurement.
No timing features are needed for culling. No performance result is claimed.
