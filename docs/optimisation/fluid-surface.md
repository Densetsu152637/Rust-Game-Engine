# Visible particle surfaces

For a custom physics registration, attach a `FluidSurfaceSink` with
`FluidFeature::new(config, status).with_surface(sink)` and register it once
in place of the stock fluid feature. Retain physics extraction and register
the other physics features you need. Standard registration remains proxy-only.

The sink selects views through `requests`. During `consume`, read the current
view's full render-size textures after the opaque fluid draw and before another
view reuses them. A later stage of the same view can use cloned views if the
consumer invalidates them each frame, including when the feature is disabled.
Check normal alpha for coverage before loading the other channels. All images
clear to zero, including on empty requested frames. Visibility includes scene
depth at the draw, so later geometry requires a fresh depth comparison.

- Depth is R32Float WebGPU depth, near zero and far one. Front hits
  across the near plane clamp to zero, matching the scene depth attachment.
  Hits with nonpositive clip w are discarded.
- Thickness is R32Float in world units. It approximates optical distance
  with the nearest sphere's chord. Overlapping spheres do not accumulate and
  geometry intersecting the back half does not shorten that chord.
- Normals are RGBA8Unorm. Decode wet pixels with `normalize(2 * rgb - 1)`.
  These are individual sphere normals. No filtering crosses dry or depth edges.

The extra payload is 12 bytes per pixel, with one cached set per feature.
Four color attachments and 24 attachment bytes per sample are required.
A request exceeding 128 MiB or missing these limits keeps the proxy draw
and delivers a reason to the sink. Disable the sink to remove the extra work.
Physics and particle caps are unchanged.

Unverified adapter test command

```sh
cargo test --locked -p engine-physics-render --test gpu_physics_render fluid_surface:: -- --ignored --test-threads=1
```

## GPU comparison

Run these unverified commands on a headless-capable adapter. Timestamp queries
are optional. A device without `TIMESTAMP_QUERY` reports null GPU durations.

```sh
cargo run --locked --release -p engine-physics-render --example opt_fluid_surface
cargo run --locked --release -p engine-physics-render --example opt_fluid_surface -- --full
```

The [replay protocol](timings.md) alternates the stock proxy with the same
draw writing auxiliary images. The fixture uses seed 17, a fixed camera, a
12, 40 or 72 particle square per side, and a moving droplet. Each sequence
starts flat. Smoke uses three frames at 128 square and full uses 60 at
1024 square. The comparison checks identical rendered RGBA digests.

Pair each baseline frame with its candidate by index. Candidate `work` counts
covered pixels using the normal alpha channel. Divide by the frame area for
coverage. `gpu_ns` measures the fluid render pass only and `gpu_bytes` counts
only auxiliary texture payload. `extraction_ns` includes fixture construction
and inserting the extract. `encoding_ns` includes rendering and submission of
the whole view. CPU totals include synchronized readbacks, with an additional
mask read on the candidate, so use pass timestamps for the GPU comparison.
No allocator instrumentation, resident memory sampling or physics stepping
is performed. No speedup or hardware result has been established.
