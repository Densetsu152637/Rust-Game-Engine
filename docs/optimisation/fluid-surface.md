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

- Depth is R32Float WebGPU depth, near zero and far one.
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
cargo test --locked -p engine-physics-render --test gpu_physics_render moving_surface -- --ignored --test-threads=1
```
