# GPU particles

`engine.particles` simulates fixed-capacity particle emitters on the GPU and
draws them as camera-facing billboards, blended into the HDR scene and
depth-tested against scene depth. The simulation advances **once per scene
tick**; drawing never advances it.

The pass is a native feature of `engine-render-pipeline`
([rendering-architecture.md](rendering-architecture.md)); the authored path is
the `ParticleEmitter` component ([project-format.md](project-format.md)). The
fluid proxies of `engine-physics-render` are a separate system and are not
affected.

## Tick contract

The simulation clock is explicit and independent of rendering:

- `ScenePipeline::advance_particles(ParticleTick { id, dt, origin }, &emitters)` is the
  only call that simulates. It validates everything first, records and submits
  its own compute work, and returns a `ParticleTickReport`.
- A `tick.id` equal to the last simulated one is a **no-op**
  (`advanced: false`, counted in `ParticleReport::repeated_ticks`), even if the
  emitter list differs; only a changed `origin` still has an effect
  ([Floating origin](#floating-origin)). Any other id advances by `tick.dt`. Ids are opaque;
  hosts pass a monotonically increasing scene tick number. `dt` must be finite
  in `(0, 0.25]`; longer steps are rejected by the pipeline (the desktop
  adapter clamps them).
- `render_view` (and every view, eye, probe or shadow pass built on it) only
  reads the pools. It leaves its scene depth for the
  [collisions](#collisions-with-scene-depth) of the next tick. Rendering the same tick for any number of views, redraws
  between ticks, `GpuRenderer::render_eyes`, and DLSS Frame Generation
  presentations (`render_generated`, `present_generated`, `present_real`) never
  simulate. Observable through `ScenePipeline::particle_report()`:
  `simulated_ticks` counts simulated ticks only, `repeated_ticks` the ignored
  repeats, and each emitter reports its own `ticks` and `spawn_attempts`.
- `emitters` is the complete live set of the tick. An id that disappears frees
  its buffers; a new id starts an empty pool; a changed `capacity` restarts the
  emitter (empty pool, fresh counters, same id).
- Multiple scene ticks between two presented frames each call
  `advance_particles`; `DesktopRunner` does so right after every
  `Runtime::tick`, using `Runtime::extract_particles()` (tick id = scene ticks
  completed, `dt` = that tick's step, `origin` = the origin the emitter transforms are
  relative to). A host that renders without this call
  draws empty pools.

## Simulation

Each emitter owns a pool of `capacity` 32-byte slots, a 16-byte counter block, the
176-byte emitter uniform and 16-byte shading uniform written every tick, a 160-byte
collider uniform, and the [draw list](#draw-list) buffers.
A tick records, per emitter, in one compute pass:

1. `integrate`: for every live slot, `age += dt`; at `age >= lifetime` the slot
   is zeroed (killed); otherwise
   `v = (v + gravity * dt) * max(1 - drag * dt, 0)` then `p += v * dt`
   (semi-implicit Euler). Survivors are counted into `alive`. An emitter with
   `collision` then runs `collide` ([below](#collisions-with-scene-depth)).
2. `emit`: `count` spawns; spawn `k` of the tick targets ring slot
   `(head + k) % capacity`. A free slot receives a new particle (age 0, not
   integrated until the next tick); a slot that is still alive **drops** the
   spawn (`dropped`). The spawn count is
   `floor(carry + spawn_rate * dt)` with the fraction carried to the next tick.
3. The [draw list](#draw-list) is rebuilt from the live slots.

A slot is alive exactly when `lifetime > 0`. The counters are
`alive` (recomputed each tick), `spawned`, `dropped` and `killed` (cumulative,
wrapping at 2^32).

### Collisions with scene depth

`ParticleEmitter::collision` (off by default) makes particles hit the scene. The surfaces
are those of the **scene depth of the last view that drew particles**, as it was rendered;
the ticks after that frame use it until another view replaces it. After `integrate` has
moved the particles, `collide` (`particles_collide.wgsl`) projects each one into that
view, rebuilds the tangent plane of the surface at its texel from the neighbouring texels
(taking the nearer neighbour per axis, so a plane does not span a depth edge), and
compares the signed distance `d` to that plane:

- it touches when it moves into the plane and
  `-(thickness + v_in * dt) <= d < radius`, with `v_in` its speed into the plane;
- it is then put at distance `radius`, its velocity along the plane is scaled by
  `1 - friction`, and `bounce * v_in` is returned along the normal.

| Setting | Range | Default |
| --- | --- | --- |
| `radius` | `0..=1000` m | 0.05 |
| `bounce`, `friction` | `0..=1` | 0.3, 0.2 |
| `thickness` | `0..=1000` m | 0.5 |

What the depth cannot tell, a particle passes through: anything outside the view, in front
of its near plane or behind its far plane, the sky, and whatever lies more than
`thickness` behind the visible surface. Without a depth nothing collides. That is the case
before the first frame with particles, after a frame that failed until the view is drawn
again, and once the view is closed or its `engine.particles` is off.
`ParticleTickReport::depth_collisions` counts the emitters that did collide with a depth.

With several views (split screen, XR eyes) the one drawn last decides, so the result
depends on what is rendered: use collisions for effects, not for gameplay. The depth is
moved with the pools when the floating origin shifts. `ParticleReference` does not model
collisions; an emitter without the setting runs exactly the passes it ran before.

### Floating origin

Pools store positions relative to the local origin. `ParticleTick::origin` is that
origin's absolute position (`WorldOrigin.offset` as applied to the transforms, zero for
hosts without one). When it differs from the origin of the last call, one compute pass
adds `old - new` (subtracted in f64, applied in f32) to every live particle before
anything is simulated or spawned, so the emitters of the new frame and the particles of
the old one line up. The pipeline remembers the origin, so a shift is applied exactly
once however often the tick is repeated, and two shifts between calls become one.
`ParticleReport::origin_shifts` counts the shifts that moved pools. The first call only
records the origin.

A tick id that repeats with a new origin moves the pools without simulating. A host that
rebases between ticks and renders before the next one feeds `extract_particles()` again.
Velocity, age and lifetime do not change. Each component is rounded once per shift to
the f32 step at its new position. Origin components must be finite and within 1e30.

### Determinism and the CPU reference

The spawn plan (count, ring head, spawn index) is computed on the CPU by
`EmitterCursor::plan`, shared by the GPU path and by `ParticleReference`, so
both see identical plans. Per-spawn randomness is a stateless PCG hash,
`unit_random(seed, n, stream)` with `n` the spawn index and stream 0 to 6
(lifetime, speed, launch cone u and v, spawn offset x, y, z); the hash and the
`h >> 8` scaling by 2^-24 are bit-identical in WGSL and Rust. The launch
direction is `normalize(axis + tan(spread) * (u * tangent + v * bitangent))`
with `u`, `v` uniform in `[-1, 1]` (a square-section cone: no trigonometry on
the GPU, so no sin/cos accuracy gap); the basis comes from the CPU.

`ParticleReference::step` performs the same step in `f32` on the CPU. Counters,
slot liveness, spawn indices and slots are exact. Positions, velocities, ages
and lifetimes agree within `REFERENCE_TOLERANCE` (1e-3 relative to `max(1, |x|)`)
because the GPU may fuse multiply-adds and rounds `normalize` differently. The
tests read the pools back with `ScenePipeline::read_particles` and compare
against the reference after N seeded ticks.

### Overflow and limits

Capacity is fixed per emitter and spawns beyond it are dropped and counted,
never grown:

- one tick asks for more spawns than `capacity`: the excess is dropped without a
  slot attempt (`ParticleEmitterReport::rate_limited`);
- a spawn whose ring slot is still alive is dropped (`ParticleCounters::dropped`).
  The ring advances per attempt, so a long-lived particle ahead of the head can
  drop a spawn while other slots are free (fragmentation); with equal lifetimes
  the ring is in age order and this does not occur. `alive` never exceeds
  `capacity`.
- `ParticleReadback::dropped_total()` is the sum of both. Every requested spawn
  is either spawned or counted as dropped.

| Limit | Value |
| --- | --- |
| Live emitters | 16 (`MAX_EMITTERS`) |
| Particles per emitter | 65 536 (`MAX_PARTICLES_PER_EMITTER`) |
| Sum of capacities | 262 144 (`MAX_TOTAL_PARTICLES`) |
| Tick step | `0 < dt <= 0.25` s (`MAX_TICK_DT`) |
| Spawn rate | `0..=1e6` per second |
| Lifetime | `0 < min <= max <= 3600` s |

Validation (`ParticleEmitter::validate`, `ParticleTick::validate`,
`validate_tick`) is pure and runs before any state or GPU change: non-finite
values, an origin out of range, zero or excess capacity, negative rates, lifetimes, speeds, sizes and
drag, a collision or soft fade value outside its range, inverted ranges, a zero direction, duplicate ids, and the emitter and
total budgets are all errors.

## Placement and blending

`engine.particles` runs in the `Transparent` stage, after `engine.transparent`
(relative to other post-transparent features by registration order). It is
disabled by default and turned on for a view while any emitter has spawned a
particle, unless the view sets `engine.particles` to `false`
(`Camera3D.render_features["engine.particles"]`). With no spawned particles the
pass does not run and the frame is bit-identical to a particle-free frame.

Drawing is one **indirect** draw of 6 vertices per emitter; the GPU writes its instance
count, the number of live particles, with no CPU round trip. Instance `i` draws the slot
of draw list entry `i`. Each billboard is a camera-facing disc (the
fragment shader discards outside the unit circle), or the whole square with a
[texture](#soft-textured-and-lit-billboards), whose half size and colour
interpolate linearly between birth and death over `age / lifetime`.
`ParticleViewReport::instances` and the view's draw statistics stay CPU values: the
**high-water slot count** `min(capacity, spawn attempts)`, a bound of the live count.

- Depth: the scene depth is loaded and tested `LessEqual`; particles never write
  depth, so nearer opaque geometry (and anything drawn earlier in the stage)
  occludes them.
- `alpha` blend: premultiplied "over" (`One`, `OneMinusSrcAlpha`). The particles of an
  emitter blend **back to front**, sorted for each view by depth along the view axis;
  equal depths keep slot order. Emitters draw in id order and are not sorted
  against each other, so two overlapping alpha emitters can blend out of order.
  Before the sort existed particles blended in slot order: only frames in which
  translucent or differently coloured particles of one emitter overlap at different
  depths look different.
- `additive` blend: `rgb * alpha` added to the scene; order independent, so it is
  drawn in slot order without sorting.
- Particles are drawn at render resolution before the `Upscale` stage, so they are
  part of the image DLSS or the native upscaler consumes, and they use the
  jittered view-projection like all scene geometry.

### Soft, textured and lit billboards

Three settings, off by default and free to combine, draw an emitter with the `vs_shaded` /
`fs_shaded` pipelines instead of the plain ones; an emitter that uses none keeps the plain
pipelines. The colour is `start_color` to `end_color` over the lifetime, as before.

- `soft_distance` (`0..=1000` m): alpha is multiplied by
  `clamp(gap / soft_distance, 0, 1)`, where `gap` is the distance along the view axis from
  the billboard to the scene surface behind it. The sky does not fade.
- `texture`: an RGBA8 sRGB texture over the square, top row up, multiplied into the colour.
  Its alpha gives the shape, so there is no disc. Sampling is linear, clamped to the edge
  and without mipmaps, so a detailed texture can shimmer when it is small on screen.
- `lit`: the colour becomes the surface colour of a matte sphere (metallic 0, roughness 1)
  that fills the billboard, lit like a mesh by the view's direct lights with their shadows
  and by the constant ambient and the sky of an atmosphere, with the screen lighting
  inputs. Environment and probe
  lighting do not apply, and particles cast no shadow. Without lights and ambient the
  particle is black.

While a drawn emitter fades, the pass attaches scene depth read-only so that it can sample
it. An adapter that cannot (no `DownlevelFlags::READ_ONLY_DEPTH_STENCIL`) draws the hard
edge; the other settings still work.

### Draw list

`particles_order.wgsl` maintains, per emitter, a list of `[sort key, slot]` entries (8
bytes each, `max(64, capacity rounded up to a power of two)` entries), the 16-byte
indirect arguments `[6, live, 0, 0]` and one `u32` per block of 64 slots:

1. After every tick three dispatches count the live slots of each block, turn the counts
   into offsets and write the live slots in slot order. Entries after them, up to the
   end of the pool, name no slot.
2. Before drawing an `alpha` emitter that may hold more than one particle, a view
   replaces the keys with view-space depths and runs a bitonic sorting network over
   `max(64, high water rounded up to a power of two)` entries. The key and the slot
   together are unique, so the result does not depend on the order an earlier view
   left behind.

The pools themselves are never reordered, so rendering still cannot change simulation
state. `reference_order` is the CPU reference of the sort (particles within rounding of
the same depth may swap), `ParticleReadback::draw_args` returns the arguments and
`ScenePipeline::read_particle_order` the list.

An adapter without indirect draw execution (`DownlevelFlags::INDIRECT_EXECUTION`) draws
the high-water count directly from the same list; entries without a slot collapse
outside the clip volume. No device feature or raised limit is requested: the passes use
64-lane workgroups and at most four storage buffers, and the vertex stage reads two
storage buffers next to the four of `engine::view`. The shaded pipelines add one uniform
buffer, two sampled textures and one sampler to the fragment stage.

## Authored settings

The `ParticleEmitter` component sits on an entity with a `Transform`. The entity
world position is the spawn centre; the launch axis is the component's local
`direction` (default +Y) rotated into world space. Fields: `capacity`,
`spawn_rate`, `lifetime` `[min, max]`, `speed` `[min, max]`, `spread` (cone half
angle, radians), `spawn_extent` (half size of the spawn box), `gravity` (world),
`drag`, `size` `[birth, death]` (billboard half size in metres), `start_color` and
`end_color` (linear RGBA, rgb up to 1000 HDR, alpha 0..1), `blend` (`alpha` or
`additive`), `seed`, `enabled`, `collision` (`{radius, bounce, friction, thickness}`,
every field optional), `soft_distance`, `texture` (a catalog texture ID; streams are not
accepted) and `lit`. The last four are written to a saved document only when they differ
from the defaults, so older documents do not change. Defaults, ranges and a valid example are in
`component_schema ParticleEmitter`. The entity's authored ID is the emitter's
identity across ticks. More than 16 enabled emitters or more than 262 144 total
capacity fail extraction with `render.particles.limit`.

A scene whose `texture` is not a declared texture asset is rejected when the project is
validated or started (`project.asset.unknown`, `project.asset.kind`). One set to an unknown
ID while the game runs fails `Runtime::extract_particles` with `render.texture.unknown`,
like the texture of a material. The renderer uploads each texture once and releases it when
no extracted emitter uses it.

## Known limits

- Particles live in world space once spawned: they do not follow a moving emitter.
- Alpha-blended emitters are not sorted against each other or against transparent
  meshes.
- Collisions know only the visible surfaces of one view, one frame late.
- No flipbooks, no per-particle random size, colour or rotation, and no shadows cast by
  particles.
- A multi-tick burst before a frame renders every tick (one compute submission per
  tick); only the pool state after the last tick is drawn.
- Counters wrap at 2^32 and spawn indices at 2^32 (the random stream repeats).
- The GPU tests (`gpu_particles`, `gpu_authored_particles`) passed in the stage 10 gate
  at `c0ab566`, before the draw list, the sort, the origin shift, the collisions and the
  shaded billboards were added; no performance number is recorded for either state.

## Degenerate emitter transforms

An emitter whose world transform makes the native description invalid (a
zero-scaled entity, the usual way to hide one, gives a zero launch direction) is
**skipped, not fatal**: `GpuRenderer::advance_particles` validates each native
emitter, drops the failing ones from the tick's set (freeing their pools) and lists
their ids in `GpuRenderer::skipped_particle_emitters()`. Every other emitter
simulates. Skipping was chosen over falling back to the authored direction because a
hidden emitter should stay hidden. `ScenePipeline::advance_particles` itself stays
strict for direct callers.
