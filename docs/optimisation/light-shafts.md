# Budgeting coloured light shafts

For renderer hosts using [fog](../rendering-fog.md), supply a frame with
`FogSettings::froxels` enabled. Call
`controls.set_with_budget(view, frame, volumes, budget)?` each frame with a
`fog::ShaftBudget`. Ordinary setters restore the original grid and all lights.
A frame without a grid continues to use analytic fog. Invalid settings leave
the previous view intact.

* `tile_pixels` must be positive. Divide each render dimension by this
  value, round up, then clamp to 16 through the authored dimension.
* `slices` caps depth samples within 8 through 128. The original range and
  quadratic spacing rule still apply. A resize replaces the texture when
  dimensions change. No previous frame contributes to the grid.
* `local_lights` limits the first surviving local entries per cluster, or
  per view with clustering off. Put important beams first in the light list.
  Zero omits local scattering. A low cap can drop secondary lights as cluster
  membership changes. Directional shadows and surface lighting retain their
  original budgets.

## Hardware comparison

These commands await hosted or hardware verification.

```sh
cargo test --locked -p engine-render-pipeline --lib fog::
cargo test --locked -p engine-render-pipeline --example opt_light_shafts
cargo test --locked -p engine-render-pipeline --example opt_light_shafts -- --ignored
cargo run --locked --release -p engine-render-pipeline --example opt_light_shafts
cargo run --locked --release -p engine-render-pipeline --example opt_light_shafts -- --full
```

Use a headless wgpu adapter supporting the normal fog compute pass and
RGBA16Float storage and filtering. The example prefers `TIMESTAMP_QUERY`.
Without it the pass still runs and GPU times are null. A missing adapter
fails the comparison. The first two commands exercise CPU checks including
grid limits, uniform encoding, shader composition, fixture and image checks.
The ignored test uses clustered and unclustered lighting and checks zero,
one and two local lights, then restores full fog.

The seed 37 scene crosses red and blue spots at 18 m amid twelve dim fill
lights. A shutter moves across a green sun, blocks both beams three metres
from the camera, then reopens after a three-metre camera cut. Smoke runs
six frames at 320 × 180. Full runs repeat the sequence twenty times at
1920 × 1080. Each JSON line compares the default 160 × 90 × 64 grid and all
lights with one change, in order, then both changes together.

1. Use 80 × 45 × 32 and all lights.
2. Keep the full grid and cap local lights at two.
3. Apply both caps.

Before timing, check separate colour lobes and the crossing, at least 10%
solar attenuation at the centre under the shutter, and exclusion of both
beams behind near depth. Report peak absolute linear RGB error and peak
horizontal or vertical neighbour difference error over the six poses. These
are quality diagnostics without a universal acceptability threshold. The
largest cut versus fresh-view pixel residual across both modes must stay at
or below 0.001. During timing the [replay runner](timings.md) compares
centre RGB presence masks at a 0.002 threshold and rejects nonfinite images.

`work` counts grid texels. `gpu_ns` measures only the froxel compute pass.
Zero or reversed query intervals are unavailable. CPU time includes rendering,
readbacks, waits and validation, with fresh view resources on the first frame
of each run. Memory, allocation and separate stage counters are unavailable.
Save compiler and revision with each report and use the same adapter and
driver. Compare repeated run ranges before drawing conclusions. No speedup
or image quality result has been established.
