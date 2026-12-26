# Fog: height fog with wind-advected noise, volumes and shadowed light

Status: implemented, merged to main and passed the stage 10 gate (c0ab566); GPU readback
tests written and run on Windows / RTX 5080 (Vulkan). Second of the stage 9
"atmosphere, fog, clouds" slices (node `render-round2` of the [engine roadmap](plans/engine-roadmap.md), dependency item
5), built on the merged [atmosphere](rendering-atmosphere.md). Clouds are the
next slice ([rendering-clouds.md](rendering-clouds.md), implemented): they reuse
the pieces listed under
[Parameters later slices can reuse](#parameters-later-slices-can-reuse) and are
composited before the fog, so the fog also covers them.

The [froxel grid](#froxel-grid) and the noise octaves (node `fx-fog-froxel`) are
implemented, as are [fog volumes](#fog-volumes) and
[fog on blended surfaces, water and reflections](#other-surfaces) (node
`fx-fog-volumes-transparency`). Their GPU tests ran on Windows / RTX 5080 (Vulkan).

## What exists

One built-in feature in `engine-render-pipeline` (`fog` module, shaders
`wgsl/fog.wgsl` and `wgsl/fog_froxel.wgsl`), disabled by default. The medium is the
WGSL module `engine::fog` (`wgsl/fog_medium.wgsl`, `wgsl/fog_volumes.wgsl` and
`wgsl/fog_surface.wgsl`, over `engine::scatter`, `wgsl/scatter.wgsl`), which other
passes import too:

| Feature | Stage | Does |
| --- | --- | --- |
| `engine.fog` | `OpaqueEffects` | Replaces the scene colour by `colour * T + source * (1 - T)` along each pixel's view ray, for opaque geometry (to its depth) and for sky pixels (to `sky_distance`). With `FogSettings::froxels`, a compute pass first fills the view's [froxel grid](#froxel-grid). |

The host feeds it through a cloneable `FogControls` handle: per view,
`FogFrame { settings, camera_position, time }` and up to 32 `FogVolume`s (`set`,
`set_with_volumes`, or `set_submerged` for a camera under water). A view without an entry draws
nothing even when the feature is enabled, and a view with the feature disabled
ignores its entry, so **absent settings give byte-identical output to a pipeline
that never registered the feature** (checked by a readback test, as is
re-enabling restoring the fogged image exactly). `register_features(&mut
registry, &controls)` registers it; the desktop host puts it in the same
registry as the atmosphere (so the ordering below applies) and fills the handle
from `Camera3D.fog` and the `FogVolume` components.

## Model

A homogeneous-in-colour participating medium with extinction

```
sigma_t(p) = density * exp(-falloff * (y - base)) * m(p)
m(p)       = 1 + amount * (2 n(p - wind * t) - 1)       n in [0, 1], m in 1 -+ amount
```

`y` is the **absolute** world height (floating origin included), `n` is 3D
value noise (quintic interpolation) on a lattice of `noise_scale` metre cells
(one to four octaves of it), and `t` the scene clock. Scattering is `albedo * sigma_t` (the rest of the
extinction is absorption), with a Cornette-Shanks phase of asymmetry `g` for the
sun (and the other lights of a froxel grid) and an isotropic term for the ambient
light.

Without a froxel grid, single scattering along a view ray of length `D` collapses
to a closed form, because the source term does not vary along the ray:

```
tau    = integral_0^D sigma_t ds                          (optical depth)
T      = exp(-tau)
source = albedo * (sun_intensity * E_sun * P_CS(cos, g) + ambient_intensity * L_ambient)
L      = L_scene * T + source * (1 - T)
```

- `E_sun` is the irradiance of the view's **first directional light** in shading
  units (lux times lighting exposure), read with `scatter_sun` in `scatter.wgsl`; no
  sun means no sun term. In a view with an atmosphere the desktop host has already
  reddened it (see [Limits](#limits-honest-list)). `P_CS` is the same Cornette-Shanks
  function as the atmosphere's Mie phase (`scatter_cornette_shanks`, shared by both
  shaders; CPU twin `atmosphere::mie_phase`). `L_ambient` is the view's ambient
  radiance (`Camera3D.lighting.ambient`, `engine_view.ambient`), scattered isotropically
  (`phase * 4 pi = 1`). The in-scatter is clamped to the atmosphere's
  `MAX_RADIANCE` (60 000) so `Rgba16Float` never receives infinity.
- **Pure height fog is exact.** For a ray from height `h0` above the base with
  vertical cosine `dy` and `x = falloff * dy * D`:
  `tau = density * (e^{-falloff h0} - e^{-falloff (h0 + dy D)}) / (falloff dy)`,
  written as `density * D * e^{-falloff h0} * (1 - x/2 + x^2/6 - x^3/24 + x^4/120)`
  for `|x| < 0.01` (the exponential difference would cancel there; zero falloff
  is Beer-Lambert). Exponents are clamped to 80 so `exp` stays finite in `f32`;
  beyond that the density stops growing, the optical depth is astronomically
  large and `T` is exactly 0 in every direction, downward rays included.
  `fog::height_optical_depth` is the same function in `f64` and is the oracle of the
  GPU density test.
- **Noise.** The first `noise_distance` metres of the ray are cut into
  `noise_steps` equal midpoint segments; each segment contributes its analytic
  height integral times `m(p_mid)`. The remainder out to `D` is the analytic
  height integral with `m = 1` (the noise has mean 1, so far fog keeps its mean
  density). With `noise_amount = 0` no noise is evaluated at all. Cost per pixel is
  at most 64 value-noise evaluations (8 hashes each) per octave; there is no per-pixel
  dithering, so coarse steps of a long `noise_distance` show as banding: keep
  `noise_distance / noise_steps` below about half a noise cell.
- **Octaves.** `noise_octaves` (1 to 4) sums that many octaves of the value noise,
  each with half the cell size, half the weight and the next seed of the one
  before, divided by the total weight so `n` stays in [0, 1]. One octave is exactly
  the noise above. Doubling the frequency keeps the wrapped noise origin valid. Fine
  octaves need proportionally shorter noise segments to be resolved.
- **Determinism.** The lattice hash is an integer PCG-style hash of the cell,
  wrapped to a period of 1024 cells per axis, seeded by `noise_seed`
  (`fog::cell_value` is the bit-identical CPU twin). The result depends only on
  settings, absolute camera position and scene time.

### Wind and the scene clock

The pattern is advected by sampling the noise at `p - wind * t`. The host
(`fog::noise_origin`, in `f64`) folds the absolute camera position, the wind and the
time into one **wrapped noise-space camera origin** (cells, modulo the lattice
period) per frame; the shader only adds the small camera-relative ray offset. So
neither a large floating origin nor a long run time ever degrades precision, and
rebasing the origin cannot move the fog. Two exact symmetries are tested:

- advecting for `dt` seconds equals moving the camera by `-wind * dt` (a readback
  test renders both and compares the whole image);
- zero wind is static for any time, bit for bit.

`t` is the **scene clock**: `SceneRenderFrame::scene_time`, filled from the
runtime's accumulated tick `dt` (`Runtime::extract_scene_frame`). It never reads wall
time, so a paused or single-stepped runtime holds the fog still, and re-rendering
the same frame later gives the same image (tested end to end with a sleep in
between).

## Froxel grid

`FogSettings::froxels` (`FroxelSettings`, `None` by default in the pipeline crate)
adds light that varies along the ray. By default the grid includes the shadowed
sun and every other light of the view.

| Setting | Default | Range | Meaning |
| --- | --- | --- | --- |
| `grid` | `[160, 90, 64]` | 16..=256 columns and rows, 8..=128 slices | fixed dimensions by default, upper bounds with a shaft budget |
| `distance` | 100 | 1..=1000 m | distance from the camera the grid covers |
| `local_intensity` | 1 | 0..=1000 | multiplies point, spot and area lights; 0 leaves them out |

With an optional [shaft budget](optimisation/light-shafts.md), the render size
and target tile size determine the column and row counts within those bounds.
The budget can also cap depth slices and local lights.

The grid is one `Rgba16Float` 3D texture per view that uses it (7 MiB at the
default size, 64 MiB at the largest). A column covers one tile of the render target
and slice `k` of `n` ends at `distance * ((k + 1) / n)^2`, so slices are thin near
the camera and need no near plane. One compute dispatch (`fog_froxel.wgsl`, one
invocation per column, front to back) evaluates the lights at the middle of each
slice.

**What a texel holds.** Not a sum of radiance but the mean over the ray from the
camera to the end of the slice, weighted by the opacity
`T_front * (1 - e^{-tau_slice})` each slice contributes: the visibility `V` of the
sun in alpha, and the phase-weighted light `G` of the other selected lights in rgb. The fog
pass samples it (trilinear) at the pixel's distance and uses

```
source = albedo * (sun_intensity * E_sun * P_CS(cos, g) * V + G + ambient_intensity * L_ambient)
```

in the formula above. The transmittance stays the full-resolution integral, and so
does the phase of the sun. An unshadowed sun has `V = 1` in every texel, so a view
whose only light is an unshadowed sun looks the same with and without a grid.

- **Shadows** are the shadow maps and filters the surfaces use
  (`engine_light_visibility` in `lighting.wgsl`): cascades, spot views and cube
  faces, without a normal bias. Beyond the last cascade the sun is unshadowed.
- **Lights.** Directional lights after the first are scaled by `sun_intensity`.
  By default the pass uses every local light in the cluster, or every local
  light in the view when `engine.lights.clusters` is off. A shaft budget caps
  that list per cluster or per view, respectively. The pass scales the selected
  point, spot and area lights by `local_intensity`. Their
  irradiance is that of a surface facing the light, and their phase function is
  evaluated per froxel. A point or spot light closer to a froxel's centre than half
  the froxel's size counts as that far away, which bounds the inverse square.
- **Beyond `distance`** the ray sees an unshadowed sun and no other light. The two
  parts are weighted by their share of the ray's opacity, so there is no seam.
- **No history.** Each frame fills the whole grid from that frame's inputs, without
  jitter or reprojection. There is nothing to reset on a camera cut, a resize or a
  changed setting; a different `grid` replaces the texture.
- **Lifetime.** `forget_view` frees a view's grid. So does the next frame in which
  `engine.fog` runs for the view without settings, without a grid or with invisible
  fog. A disabled `engine.fog` does not run, so the view keeps its grid (7 MiB at the
  default size) until `forget_view` or such a frame. In the desktop host, removing
  `Camera3D.fog` also disables the feature and therefore keeps the grid.

### Fog authored in a project

The desktop host gives every authored `Camera3D.fog` the default grid. What changes
for a scene with fog:

- a sun with shadows enabled now shadows the fog within 100 m (light shafts);
- additional directional lights and point, spot and area lights now light the fog;
- a scene whose only light is a sun without shadows (the default of
  `DirectionalLight`) looks as before.

Scenes without fog run neither pass. The froxel settings and `noise_octaves` are
settings of the pipeline crate only: `Camera3D.fog` has no fields for them yet, and
the desktop host uses one octave. The cost of the grid has not been measured.

## Fog volumes

A volume is a box or an ellipsoid of extra fog. Its extinction adds to that of the
air:

```
sigma_t(p) = sigma_air(p) + sum over volumes of density * (1 - softness + softness * f(p))
f(p) = (1 - x^2)(1 - y^2)(1 - z^2)   box,       with (x, y, z) in the unit space of the shape
f(p) = 1 - x^2 - y^2 - z^2           ellipsoid
```

- **Exact depth.** Along a ray the profile is a polynomial of degree six at most, which
  a four-point Gauss-Legendre rule integrates exactly between the entry and the exit.
  Volumes are neither marched nor dithered, whatever their size or distance.
- **Colour.** `albedo` in the formula of [Model](#model) becomes the mean albedo of the
  media along the ray, weighted by the opacity each adds to what is in front of it. The
  ray is cut at the borders of the volumes; within one piece the media count as evenly
  mixed (and the air as free of noise). So a dense volume hides the colour of one behind
  it, in any list order.
- **Light.** Volumes are lit like the air: the same phase, sun and ambient multipliers,
  and with a [froxel grid](#froxel-grid) the same shadowed sun and local lights. The
  grid stores one mean light per ray, so a ray through two volumes gives both the mean of
  their light.
- **Sky.** `sky_distance` limits the air only. In front of a sky pixel every volume
  within 1000 km counts.
- **Without air fog.** A zero `density` in the settings leaves the volumes as the only
  fog.
- **Cost.** There is no tiling: every ray tests every volume of the view, hit or not.
  The colour of the media needs that once per piece the ray is cut into, up to two pieces
  more per volume crossed. So the cost of a ray grows with the volumes in the view times
  the volumes it crosses, quadratically when they all overlap. Each fogged pixel, blended
  fragment and reflection hit evaluates one such ray, and a water fragment can evaluate
  more than one. The froxel grid tests every volume once per slice of a column. The cost
  has not been measured.

The CPU reference is `fog::fogged_with_volumes` (`fog/volume.rs`).

### Fog volumes in a project

The `FogVolume` component sits on an entity with a `Transform`:

| Field | Default | Range | Meaning |
| --- | --- | --- | --- |
| `version` | 1 | 1 | schema version |
| `enabled` | true | | a disabled volume is not extracted |
| `shape` | `{"type":"box","size":[10,10,10]}` | sizes and radius 0.01..=1e5 m | `box` with full extents `size`, or `sphere` with `radius`; the entity's rotation and scale apply, so a sphere can become an ellipsoid |
| `density` | 0.1 | 0..=10 /m | extinction at the centre |
| `albedo` | `[0.8, 0.85, 0.9]` | 0..=1 per channel | fog colour under white light |
| `softness` | 0.5 | 0..=1 | 0: uniform with a hard edge; 1: falls to zero at the surface |

`Runtime::extract_scene_frame` puts the enabled ones into
`SceneRenderFrame::fog_volumes` in entity ID order. The desktop host turns `engine.fog`
on for a frame with volumes; `render_features["engine.fog"] = false` wins.
`Runtime::render_pipeline_status`, and so a headless run, reports the same. A camera
without `Camera3D.fog` then gets clear air with the default lighting of `Fog3D`.

Input is checked before any GPU work: `fog_volume.invalid` (a value out of range or
not finite, also when the project loads), `scene.component.invalid` (no `Transform`),
`render.fog_volume.transform` (a missing world transform, or one that cannot be
inverted) and `render.fog_volume.limit` (more than 32 enabled volumes in the frame).
`FogControls` checks the native form again and rejects it with `Error::Invalid`.

## Other surfaces

`engine.fog` is a full-screen pass over opaque geometry and the sky. It also publishes
its medium at bindings 16 and 17 of the view group (`engine::fog`), where the passes
below read it. In a view without fog the medium is zero and every colour stays as it is.
The same functions put the [clouds](rendering-clouds.md#blended-surfaces) in front of
blended meshes and water, behind the fog.

- **Blended meshes** (`engine.transparent`, built-in material and material graphs) apply
  the fog between the camera and the fragment before their alpha
  (`engine_surface_fog(color, world, input.position.xy)`, after aerial perspective). The
  function evaluates the same integral as the pass and reads the same froxel grid, so a
  pane at the distance of a wall is fogged like the wall. A blended mesh with a custom
  shader must call it itself.
- **Water surface** (`world.water`): the finished colour, with reflection, highlight and
  foam, is fogged by the distance to the surface. The refracted scene behind it comes
  from a copy that `engine.fog` has already fogged down to the lake bed, as if there were
  no water. The shader takes that fog off first, so the ground is absorbed by the water
  and fogged by the air above it only. The removal is capped where the fog between the
  surface and the ground lets less than an eighth of the light through: the 11-bit
  colour no longer holds the scene there, and the ground looks too dark instead of noisy.
- **Under water** the water's own fog (`world.water.underwater`) fills the space in front
  of the camera and the air fog stays off there. What is seen through the surface from
  below is fogged by the air between the surface and the object, before the water
  absorbs it.
- **Screen-space reflections** (`engine.ssr`) fog the hit colour along the reflected ray,
  from the reflecting surface to the hit. `engine.fog` then adds the fog between the
  camera and the surface, so a reflection is fogged by its whole path. The froxel grid
  covers view rays only: the reflected part, and the air seen from under water, get an
  unshadowed sun, the ambient and no local lights.

These change the image of an existing project that combines `Camera3D.fog` with blended
meshes, water or screen-space reflections. Projects without fog render as before.

## Placement decisions

- **`OpaqueEffects`, after `engine.ssr` and `engine.atmosphere.aerial`.** The
  stage order is `engine.surface_material`, `engine.decals`, `engine.ssr`,
  `engine.atmosphere.aerial`, `engine.fog`. The fog is a full-screen ping-pong
  pass (`opaque_effect_io`) that reads colour and depth, like aerial perspective,
  and is constrained `.after("engine.ssr").after("engine.atmosphere.aerial")`.
  Fog last treats it as the medium nearest the camera: the thin atmosphere's tint
  is applied to the surface first and the surface-plus-tint is then seen through
  the fog. For two media in series along the same ray this is the physically
  correct composition order for the near medium (the far medium's in-scatter is
  attenuated by the near one), and because both operations are
  `scene * T + S` they remain well-behaved in either order; no evidence argued
  for the reverse, and the registration-order unit test pins this one. The
  constraint is ignored (as the framework does for unknown names) when the
  atmosphere is not registered. Register both in one registry (the desktop host
  does) so the constraint is applied across them.
- **Clouds run before the fog.** `engine.clouds` is ordered between
  `engine.atmosphere.aerial` and `engine.fog` ([rendering-clouds.md](rendering-clouds.md)),
  so the fog is applied over the cloud-composited colour; the fog distance of a
  sky pixel stays `sky_distance` and is not extended to the cloud distance.
- **SSR reflections are fogged in two parts.** SSR runs earlier and fogs the
  reflected ray itself ([Other surfaces](#other-surfaces)); the result is in the scene
  colour of the reflecting pixel, which this pass fogs by that pixel's view distance.
  Aerial perspective still knows only the second part. Decals are applied before SSR and
  are fogged with the surface.
- **Sky pixels (depth at the far plane)** are fogged over `sky_distance` metres
  along their view ray, `0` leaving them untouched. The default 10 km gives a
  horizon haze that matches fogged distant terrain (otherwise terrain fogged to
  the fog colour would meet an unfogged sky in a visible seam). Set it near the
  camera's far plane if the terrain fades out at the far plane; the sky is the
  fog colour at the horizon (ray crosses the full layer) and clears upward because
  the integral converges to `density e^{-falloff h0} / (falloff dy)`. With the
  atmosphere's sky enabled the fog multiplies the atmosphere's sky colour by
  `T` and adds the in-scatter, i.e. the fog sits between the camera and the sky.
- **Water and underwater fog: no double fogging.** `world.water.underwater`
  (`Transparent` stage) fogs *every* pixel by its distance with the water's own
  colour/density when the camera is below a water surface, and runs after
  `OpaqueEffects`. If the air fog also ran, the whole view would be fogged by
  both media. The desktop adapter therefore **places the fog beyond the water
  surface for a view whose camera is under one** (`FogControls::set_submerged`), using
  exactly the test the underwater pass uses
  (`engine_world_render::water::camera_underwater` over `WaterRenderSet`), and only
  while `world.water.underwater` is enabled in that view (otherwise nothing else would
  fog the view). The full-screen pass then does not run, and only the water surface
  reads the fog. Pinned by
  `renderer::fog::tests::a_submerged_camera_gets_no_air_fog` and the desktop
  readback `a_submerged_camera_is_not_fogged_twice`.
- **Large worlds.** The host sums the applied origin and the origin-relative
  camera in `f64` per axis (`fog::absolute_position`); height above the base and
  the wrapped noise origin are computed in `f64` before narrowing.
- **Ray directions and distance** share `scatter.wgsl` with the aerial pass: the
  near-plane point of the (jittered) inverse projection, euclidean distance for
  perspective views and view-axis depth for orthographic ones. Jittered temporal
  views therefore fog along the shifted ray (a readback test fails if the jitter
  is ignored).

## Authored settings

`Camera3D.fog` (absent or `null` = off; `{}` = defaults, pure height fog; see
[project-format.md](project-format.md)). Setting it turns `engine.fog` on for that
camera's view; `render_features["engine.fog"] = false` disables it and wins over
the automatic enable. It lives on the camera like the other per-view effects.

| Field | Default | Range | Meaning |
| --- | --- | --- | --- |
| `density` | 0.01 | 0..=10 /m | extinction at `base_height`; 0 disables the fog |
| `height_falloff` | 0.1 | 0..=1 /m | exponential decay with height; 0 is uniform fog |
| `base_height` | 0 | +-1e7 m | world height where the density equals `density` (below it the density grows) |
| `albedo` | `[0.8, 0.85, 0.9]` | 0..=1 per channel | fog colour under white light |
| `anisotropy` | 0.3 | -0.99..=0.99 | Cornette-Shanks asymmetry; positive: bright toward the sun |
| `sun_intensity` | 1 | 0..=1000 | multiplies the in-scatter of the directional lights |
| `ambient_intensity` | 1 | 0..=1000 | multiplies the ambient in-scatter |
| `sky_distance` | 10 000 | 0..=1e6 m | distance integrated for sky pixels; 0 leaves the sky |
| `noise_amount` | 0 | 0..=1 | noise strength `1 -+ amount`; 0 = no noise |
| `noise_scale` | 20 | 0.5..=1e5 m | noise cell size |
| `noise_distance` | 300 | 1..=1e5 m | distance marched with noise; beyond it plain height fog |
| `noise_steps` | 16 | 1..=64 | noise segments per pixel |
| `noise_seed` | 0 | `u32` | selects the noise pattern |
| `wind` | `[0, 0, 0]` | +-200 m/s per axis | advects the noise; 0 is static |

Non-finite or out-of-range values fail validation (`camera3d.fog.invalid`) before
any GPU work, in `Camera3D::validate`, again in `FogFrame::new` /
`FogControls::set` (a rejected set leaves the previous state) and in the desktop
adapter. The schema (`describe_component` for `Camera3D` over MCP) documents
every field. The wind is a pure authored velocity; scripts that want gusts
change `Camera3D.fog.wind` between ticks.

## Limits (honest list)

- **Coarse light.** Shadows and local lights have the resolution of the froxel grid:
  shaft edges are as soft as a tile, thin distant shadows are missed, and thick
  slices blur along the ray. Without a grid (`froxels: None`) the sun is unshadowed
  and no other light scatters.
- **Shadow maps only.** Lights without shadows light the fog through walls, and the
  screen-space sun visibility of ray-traced shadows does not apply inside the fog.
  There is no planet shadow, clouds shadow the sun only inside the froxel grid
  ([rendering-clouds.md](rendering-clouds.md#shadows-and-light-shafts)), and the fog
  does not attenuate lights for the air or the fog between the light and the sample.
  In a view with an atmosphere the desktop host has already reddened the sun at the
  camera's altitude, see [rendering-atmosphere.md](rendering-atmosphere.md).
- The ambient term is the flat view ambient, not the IBL.
- In an orthographic view the density uses the camera's height for every pixel.
- **Not every blended pass.** GPU particles, fluids, world-space UI panels and blended
  meshes whose custom shader does not call `engine_surface_fog` are drawn without fog.
- **Ray-traced reflections** (`engine.rt.reflections`) carry no hit distance, so they are
  fogged by the reflecting surface's distance only. So are the image-based and sky
  specular of surfaces and the ambient reflection of water.
- **Volumes** have no noise, no wind, no emission and no phase function of their own, and
  cast no shadow. One ray has one mean light, see [Fog volumes](#fog-volumes).
- Noise is value noise on a periodic lattice (1024 cells): it repeats every `1024 * noise_scale` metres. No
  per-pixel dithering of the step offset (banding for coarse steps). There is one air fog
  per camera; every camera sees the same volumes.
- Unbounded exponential density below `base_height`: a camera far below the base
  sees (correctly) near-opaque fog.
- The fog is a camera effect, so editor viewports and split screens can differ.
- `Rgba16Float` quantisation applies (GPU comparisons used 1 to 3 percent
  tolerance against the `f64` reference).

## Parameters later slices can reuse

- `scatter.wgsl` (Cornette-Shanks phase, pixel ray, view distance, sun lookup) is
  shared by the atmosphere and the fog, and is what a cloud pass should import.
- `fog::value_noise` / `fog_medium.wgsl::engine_fog_noise`, the wrapped `noise_origin` and the
  scene-clock plumbing (`SceneRenderFrame::scene_time`) are the wind-advected
  density source clouds need; only the height-layer shape and a march with
  self-shadowing differ.
- `FogFrame` carries absolute camera position and time, so a cloud layer at a
  world altitude needs no new floating-origin handling.

## Tests

CPU (`cargo test -p engine-render-pipeline --lib fog`, `-p engine-project --test
rendering -- render_fog::`, `-p engine-desktop --lib renderer::fog`):

- settings ranges and non-finite rejection, frames/controls independence and
  rejected-set safety, absolute position summed in `f64` and rebasing invariance,
  uniform layout, froxel settings, slices and dispatch size, feature stage/order/defaults (after SSR and aerial perspective,
  before transparents), composition and naga validation of both shaders and of a blended
  surface that imports `engine::fog`;
- volumes: ranges, transforms and the 32-volume limit, depth against a 200 000-step
  numeric integral (box, ellipsoid, soft and hard edges), mean albedo of ordered and
  overlapping volumes, the reference without volumes equal to the old one, submerged
  controls and the uniform layout;
- model: closed form against a 200 000-step numeric integral (up, down, level,
  below the base, uniform), continuity across the series switch, finite and
  non-negative in extreme geometry, noise determinism / range / mean / periodicity /
  seed, octaves, the noise origin (wrapped, rebasing invariant, wind equals a moved camera),
  modulation bounds and the noise distance, fogged-pixel blend and sun
  anisotropy;
- project: authored JSON to runtime to snapshot round trip, feature enabling and
  precedence, scene clock follows ticks, closed schema whose defaults equal the
  struct's, every range rejected; `FogVolume` loading, ID order, scaling, limit, error
  codes and schema, the reported pipeline status, and a scene without one unchanged; desktop adapter: position and
  clock mapping, disabled feature, invalid settings, volumes with and without a camera
  fog, submerged camera.

GPU (RTX 5080, ignored tests): `cargo test -p engine-render-pipeline --test
gpu_fog -- --include-ignored --test-threads=1`:

| Test | Asserts |
| --- | --- |
| `density_matches_the_analytic_height_transmittance` | wall transmittance equals the closed form within 1 % across densities, falloffs, looking up and down; more density gives lower transmittance; uniform fog is Beer-Lambert |
| `base_height_and_camera_altitude_move_the_fog_layer` | a higher camera sees thinner fog; raising the base restores it; an applied origin counts toward altitude |
| `in_scatter_is_brighter_toward_the_sun_and_follows_it` | in-scatter toward the sun is more than 5x that away from it, follows azimuth and elevation, mirror-symmetric, matches the reference, intensity scales it, no light means none |
| `ambient_and_albedo_tint_the_in_scatter` | ambient-only in-scatter is albedo-tinted and scales with `ambient_intensity` |
| `farther_surfaces_are_more_fogged_and_near_ones_are_untouched` | fog grows with wall distance, a wall 1.5 m away is unchanged within 1 %, all match the reference |
| `sky_pixels_are_fogged_only_up_to_the_sky_distance` | `sky_distance` 0 leaves the sky exactly black, otherwise sky pixels match the reference, denser toward the ground, longer distance fogs more, geometry hides the sky |
| `orthographic_views_fog_along_the_view_axis` | parallel rays, view-axis distance, uniform finite image |
| `noise_matches_the_cpu_march_and_varies_across_the_view` | GPU equals the CPU march (3 %), roughness 3x the smooth fog, plain height fog beyond the noise distance, other seed differs, a camera billions of metres from the origin with a long time still matches |
| `wind_advects_the_noise_with_the_scene_clock` | time changes the image, advecting equals moving the camera against the wind (< 2e-4), reverse wind differs, +x wind slides the pattern right and -x left, zero wind static for any time, same time same image |
| `disabled_or_unconfigured_fog_is_identical_to_a_pipeline_without_it` | feature off, no settings, zero density are bit-identical to a pipeline without it; re-enabling restores the fog |
| `resize_two_views_and_forget_view` | targets recreate on resize, two views keep their settings apart, `forget_view` drops the state |
| `jittered_views_fog_along_the_shifted_ray` | jittered rays and distances match the reference; an unshifted shader would miss at least 20 pixels |
| `an_unshadowed_sun_scatters_the_same_with_and_without_the_grid` | same image within 2e-3 with and without a grid, with noise, for walls inside and beyond the grid, the sky and an orthographic view |
| `a_shadowed_shaft_is_visible_behind_an_occluder` | the ray through a blocker's shadow loses the in-scatter of the shadowed segment (5 %); fog in front of the shadow, above it, with an unshadowed sun or without a grid matches the lit reference |
| `every_directional_light_scatters` | a second, green sun adds its closed form (3 %) |
| `local_lights_scatter_with_colour_cone_and_shadow` | a point light matches a numeric integral along the ray (5 %), with and without clustering; intensity scales it, two lights add, a spot lights only its cone, a blocker removes the light |
| `noise_octaves_match_the_cpu_march` | four octaves equal the CPU march (3 %) and differ from one |
| `the_grid_keeps_no_state_between_frames_sizes_and_views` | the same frame gives the same bits after turning, resizing, another grid size, another view and `forget_view` |
| `fog_is_opaque_in_every_direction_far_below_the_base` | a camera 10 km below the base sees `T = 0` upward and downward, with and without noise |
| `extreme_fog_and_lights_stay_finite` | dense, thin and vanishing fog with lights at the camera gives finite, non-negative pixels |
| `fog_volumes_match_the_reference_in_clear_air_and_in_fog` | box and ellipsoid, hard and soft, in clear air, in fog and with a grid: walls behind, inside and in front of the volume and the sky match the reference (2 %) |
| `overlapping_and_ordered_volumes_match_the_reference` | three volumes listed back to front match the reference and the front one hides the others; the same volumes in an orthographic view |
| `volumes_take_the_shadowed_light_of_the_grid` | a volume in a blocker's shadow keeps less than 5 % of its sunlight |
| `a_transparent_mesh_is_fogged_by_its_own_distance` | panes in front of, inside and behind a volume match `alpha * fog(pane) + (1 - alpha) * fog(wall)` (2 %); without fog the image equals a pipeline without the feature |
| `a_transparent_mesh_sees_the_light_shafts_in_front_of_it` | a black pane shows the shaft an opaque wall at its distance shows (1 %) |
| `reflections_are_fogged_along_the_whole_view_path` | a mirrored wall matches the fog of both legs (4 %), with air, with a volume only the reflected ray crosses, and with both |

`cargo test -p engine-desktop --test gpu_fog -- --include-ignored --test-threads=1`:
authored fog end to end (reference match, sky, rebasing, disable/enable
bit-exactness, resize), the scene clock driving the wind through real runtime
ticks, and the submerged camera getting no air fog. A `FogVolume`
without `Camera3D.fog` matches the reference and can be turned off by the camera
(`an_authored_fog_volume_renders_without_a_camera_fog`).

`cargo test -p engine-world-render --test gpu_water -- --include-ignored
--test-threads=1`: `the_water_surface_is_fogged_by_the_air_in_front_of_it` (the finished
surface is fogged once, by the distance to it) and
`underwater_the_air_beyond_the_surface_is_fogged` (a ceiling above the water is fogged by
the path beyond the surface, a wall in the water is not).
