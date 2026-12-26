# Lighting a pool floor

For a fixed overhead view looking along world -Z, prepare a linear RGBA8Unorm
floor texture matching the render size. Use the RGB channels for the tiled
material and alpha for wet light visibility. Write zero alpha outside the
pool, under occluders and on dry receivers. Update the mask as shadows or the
pool footprint change. The floor must support TEXTURE_BINDING.

Create `engine_physics_render::caustics::Caustics::new(device, &floor, mode)`.
Clone `output()` and retain `fallback()` before attaching the pass through
[`FluidFeature::with_surface`](fluid-surface.md). Sample the output as a
material in a later main-view pass. The host supplies the receiver and draws
it. The opaque particle proxy still writes scene depth. Recreate the pass
when the target changes. Omit the sink and sample the original floor to
switch off, as in stock registration.

- `Mode::Full` uses each visible normal. A parallel ray refracts from air to
  water with index ratio 0.75. The planar separation is one eighth of the
  image height. This assumes square pixels and aligned pool and view axes.
- `Mode::Half` uses the upper left sample of each 2x2 block on even images.
  The resolve still rejects shadow and dry pixels at full resolution. Small
  features can disappear or alias.
- `Mode::Projected` uses a fixed sinusoidal pattern. If the surface request
  fails, the sink records the reason and falls back to this mode with floor
  alpha as the sole coverage mask. For a standalone pattern call `encode`
  with no normals. Supply complete wet visibility even on unsupported views.

Each source deposits up to 256 integer units bilinearly. Out-of-range taps
and fractional remainders are lost. The receiver multiplies RGB by at most
1.5 and keeps alpha. No frame history or physics changes are involved.
The pass accepts up to 12 million pixels. Budget four bytes per pixel for
output and another four per projected grid cell for refraction. The pattern
uses one scratch word. Use a WebGPU compute device supporting 8x8 groups,
a writable storage buffer and RGBA8Unorm storage texture. On creation error
report the reason and keep the original floor.

## Unverified comparison commands

```sh
cargo test --locked -p engine-physics-render --lib caustics
cargo test --locked -p engine-physics-render --example opt_caustics
cargo test --locked -p engine-physics-render --example opt_caustics -- --ignored --test-threads=1
cargo test --locked -p engine-physics-render --test gpu_physics_render caustics_follow_live_particle_coverage -- --ignored --test-threads=1
cargo run --locked --release -p engine-physics-render --example opt_caustics
cargo run --locked --release -p engine-physics-render --example opt_caustics -- --full
```

The first two commands run shader validation, budget and fixture checks
without an adapter. The remaining commands require a headless compute
adapter. TIMESTAMP_QUERY is optional. The ignored tests check moving waves,
repeatability, escaped rays, concentration and missing surface data.
The live particle test also requires fluid surface attachments. It reads
the lit floor before, during and after occlusion, then removes the particles.

The [replay](timings.md) uses seed 17 with flat water followed by moving
waves over tiles, a dry margin and a rectangular shadow. Smoke uses three
128-square frames and full uses 60 at 1024 square. The fixture generates
normals directly in the surface format to isolate the lighting pass. Each
pair compares full resolution with half, projected or off. The digest covers
the input floor and normals. Every output is checked for visibility and
brightness. The worst per-frame RGB mean absolute error against full in
8-bit units is recorded before timing, including the intentional differences
for off and projected.

Work counts logical scatter and resolve invocations. GPU bytes include
scratch and output only. GPU timing covers compute dispatches, excluding
the buffer clear. Extraction generates normals and encoding includes upload
and submission. Total CPU time includes synchronized readback and validation.
Unavailable timings, resident memory and allocation counts remain null.
No measured speed or quality result is available yet.
