# Clouds: ray-marched volumetric cloud layer

Status: implemented. The flat layer passed the stage 10 gate (c0ab566) and its GPU
readback tests were run on Windows / RTX 5080 (Vulkan); the planet, the shadows and the
sunlight through the atmosphere (node `fx-clouds-lighting`) have GPU tests that the
release train runs. Third and last of
the stage 9 "atmosphere, fog, clouds" slices (node `render-round2` of the [engine roadmap](plans/engine-roadmap.md),
dependency item 5), built on the merged [atmosphere](rendering-atmosphere.md)
and [fog](rendering-fog.md): it reuses their shared scattering helpers
(`wgsl/scatter.wgsl`), the fog's value noise and wrapped noise origin, and the
scene clock `SceneRenderFrame::scene_time`.

## What exists

Two built-in features in `engine-render-pipeline` (`clouds` module, shaders
`wgsl/clouds.wgsl`, `wgsl/clouds_shadow.wgsl` and their shared `wgsl/clouds_medium.wgsl`,
CPU reference `clouds/model.rs`), disabled by default:

| Feature | Stage | Does |
| --- | --- | --- |
| `engine.clouds` | `OpaqueEffects` | Replaces the scene colour by `colour * T' + inscatter * f` where `T` and the in-scatter come from marching the view ray through a cloud layer, limited by the pixel's scene depth (or the sky). |
| `engine.clouds.shadows` | `Prepare` | Renders the optical depth of the layer toward the sun into a map that shadows the sun on surfaces and in the fog ([below](#shadows-and-light-shafts)). |

The host feeds it through a cloneable `CloudControls` handle: per view,
`CloudFrame { settings, camera_position, time }`. A view without an entry draws
nothing even when the feature is enabled, and a view with the feature disabled
ignores its entry, so **absent settings give byte-identical output to a pipeline
that never registered the feature** (readback-tested, as is re-enabling restoring
the clouded image exactly, zero density and zero coverage). `register_features`
registers both; the desktop host registers them in the same registry as the
atmosphere and the fog (so the ordering below applies) and fills the handle from
`Camera3D.clouds`.

`CloudControls::with_atmosphere(controls)` makes the clouds of a view follow the
atmosphere that `controls` holds for it: its planet, and the sunlight that its air lets
through. The desktop host does this. `CloudControls::default()` ignores atmospheres.

## Model

The layer lies between the world altitudes `base_altitude` and `top_altitude`
(floating origin included), flat or around a planet ([below](#planet)). With `y` the
height above the base, `h = y / thickness` in `0..1`, and `c` the point in wrapped
noise space, the extinction is

```
sigma_t = density * remap(mix(1, fbm(c), amount), coverage) * profile(h)
remap(n, k) = clamp((n - (1 - k)) / max(k, 1e-3), 0, 1)
profile(h)  = smoothstep(0, 0.1, h) * (1 - smoothstep(0.6, 1, h))
fbm(c)      = sum_i 0.5^i noise(2^i c, seed + i) / sum_i 0.5^i      i < octaves <= 4
```

`noise` is the fog's quintic value noise on a periodic 1024-cell lattice; the
cell size is `noise_scale` metres. **Coverage** raises the threshold: at `k` the
lowest `1 - k` of the noise values hold no cloud and the rest is stretched to
`0..1`, so coverage 0 is empty, 1 passes the noise through, and more coverage
never removes cloud from a point. The **height profile** rounds the base
(rises over the lowest 10 %) and thins toward the top (falls over the highest
40 %); it integrates to `0.75`, so with `amount = 0` (a constant noise field) a
ray crossing the layer has the closed form

```
T = exp(-density * thickness * 0.75 / |dy|)        (slab_transmittance)
```

used as the oracle of the density GPU test.

**Primary march.** The ray is clipped to the layer (`Shell::interval`, which is
`layer_interval` for a flat one) and to `min(scene distance, max_distance)`; the segment is split into `primary_steps`
equal midpoint samples (at most 96). Per sample with `sigma > 0` and step length
`dt`, the step transmittance is `exp(-sigma dt)` and

```
inscatter += T * source * (1 - exp(-sigma dt))        T *= exp(-sigma dt)
```

(the source is constant over a step; this is the energy-conserving form used by
the fog). **Early exit:** the loop stops when `T < 0.01` (so a nearly opaque
pixel can be up to one step above the exact transmittance). In a flat layer horizontal
rays only see the layer from inside it. Rays that leave it upward or point away from it
cost nothing (no samples are taken).

**Lighting.** The sun is the view's first directional light (`scatter_sun`, the
atmosphere's lookup) with irradiance `E` (lux times exposure). With an atmosphere `E` is
the irradiance above it, which `AtmosphereFrame::sun_irradiance` keeps when the host
attenuated the light for the camera's altitude. `visibility` is the share that reaches the
sample ([below](#sunlight-at-the-clouds)). Each sample marches
`light_steps` midpoint samples (at most 12) over `light_distance` metres toward the sun and accumulates the optical depth
`tau` (Beer-Lambert self-shadowing: the base of a cloud sees the sun through the
cloud above it and is darker than its top). The source per unit extinction is

```
source = albedo * ( E * sun_intensity * visibility * sum_{k<3} a^k P(mu, c^k) exp(-b^k tau)
                  + ambient * ambient_intensity * (0.5 + 0.5 h) )
a = b = c = 1/2
P(mu, s) = 0.7 CS(mu, g s) + 0.3 CS(mu, -0.3 s)            CS = Cornette-Shanks (scatter.wgsl)
```

`P` is a **dual-lobe** phase: a forward lobe with the authored `anisotropy` `g`
(the silver lining brightens clouds viewed toward the sun) and a fixed weak
backward lobe. The `k` sum is the Wrenninge **multiple-scattering
approximation**: each octave attenuates the optical depth, widens the phase and
lowers the amplitude by half; `multiple_scattering = false` keeps only `k = 0`
(single scattering). It is an artistic approximation, not a radiative-transfer
solution. The ambient term is the flat view ambient, scaled linearly from half
at the base to full at the top. An absent light means no sun term.

### Sunlight at the clouds

`visibility` depends on the altitude of the sample and the elevation of the sun there,
which on a planet changes along the view ray:

| Layer | Visibility |
| --- | --- |
| with an atmosphere | the part of the sun's disk above the planet's horizon, times the transmittance to space from the atmosphere's lookup table (per channel) |
| with `planet_radius` only | the part of the sun's disk (angular radius 0.00465) above the planet's horizon |
| flat | `smoothstep(0, 0.05, sun.y)`: no planet hides the sun, so it fades out toward the horizon plane |

The horizon of a sample at altitude `a` lies `atan(sqrt(a (2R + a)) / R)` below the
horizontal, so high clouds still glow, reddened by the air, after the sun has set on the
ground, and high clouds under a low sun are whiter than low ones. The disk edge is the
same `smoothstep` over its diameter as in `atmosphere::sunlight`, which is the CPU
reference. For clouds above the top of the atmosphere the transmittance starts where the
way to the sun enters the air, and is 1 when it misses the air.

### Planet

With a planet the layer is the shell between two spheres around its centre, which lies
straight below the camera at world `y = -R`. World `y = 0` is the surface, as for the
atmosphere. The radius is the one of the view's atmosphere, else `planet_radius`; 0 is a
flat layer, as is one whose base would lie less than 1 km from the planet's centre.

- A level ray from the ground meets the layer at its horizon distance
  (`sqrt(b (2R + b))` for a base at `b` metres; 138 km at 1500 m on the Earth) instead
  of never. The default `max_distance` of 40 km ends before that and leaves a gap above
  the horizon (about 2 degrees with the default layer); raise it to close the gap, and
  soften the far end with `fade_distance`.
- The ray ends at the planet, so no cloud shows below the horizon. Geometry farther away
  than that, on a flat game world, gets only the clouds up to there.
- From above the clouds a ray can leave through the base, miss the planet and come back
  into the layer. The march spans the hollow in between, which costs samples.
- Heights use `u / (|P| + r)` with `u = |P|^2 - r^2`, as in the atmosphere, so `f32`
  stays accurate at planetary radii.
- The noise is still sampled in world space, not bent with the shell.

### Shadows and light shafts

`engine.clouds.shadows` runs while its feature is enabled and `shadow_strength` is above
zero. It renders a 512 x 512 `Rgba16Float` map every frame: a square grid across the
sun's direction, `shadow_distance` metres to each side of the camera, one line toward the
sun per texel, 48 samples through the layer. Each texel stores where along the line the
clouds begin, their mean extinction and their optical depth, so a point below the layer
gets all of it and a point inside the layer the part above it. The grid moves in whole
texels of the absolute position, so a moving camera does not make the shadows swim.

`engine::lighting` multiplies the visibility of the sun, the first directional light, by

```
1 - shadow_strength * smoothstep(0, 0.05, sun.y) * edge * (1 - exp(-tau))
```

in `engine_light_visibility` and where a screen-space (ray traced) visibility replaces the
shadow maps. Everything that asks for the light of the sun there is shadowed: built-in
meshes that receive shadows, terrain, foliage, lit particles, custom materials that use
those functions, and the froxel grid of `engine.fog`. **Light shafts** therefore follow
from the fog: where its grid covers the view (the desktop host uses the default grid, 100
m), the sun lights the medium only through the gaps between the clouds. Beyond the grid
the fog sees an unshadowed sun.

`edge` fades the shadow out over the outer tenth of the map; beyond it the sun is
unshadowed. The strength fades out over the last three degrees above the horizon, where
the way through the layer becomes too long for the samples. Ambient light, sky light and
global illumination are not shadowed.

**Horizon fade.** `fade_distance > 0` scales the cloud opacity by
`f = exp(-entry / fade_distance)` at the distance where the ray enters the layer,
so distant clouds dissolve into the (already aerial-perspective-tinted) sky:
`T' = 1 - f (1 - T)`, in-scatter times `f`.

### Wind and the scene clock

`CloudFrame::time` is `SceneRenderFrame::scene_time`, the runtime's accumulated
tick time, and the noise is sampled at `p - wind * t`. The host folds the
camera, wind and time into one **wrapped noise origin** in `f64`
(`fog::noise_origin`, shared with the fog), so the shader only sees small
coordinates: floating-origin rebases, huge absolute positions and long runs keep
their precision. The wind therefore equals a camera moved against it, to the
bit (tested), zero wind is static at any time, and the same time gives the same
image.

## Placement decisions

- **`OpaqueEffects`, after `engine.ssr` and `engine.atmosphere.aerial` and before
  `engine.fog`.** The stage order is `engine.surface_material`, `engine.decals`,
  `engine.ssr`, `engine.atmosphere.aerial`, `engine.clouds`, `engine.fog`. The
  cloud pass is a full-screen ping-pong pass (`opaque_effect_io`) that reads
  colour and depth; its constraints are `.after(SSR).after(aerial)`, and the fog
  adds `.after(CLOUDS)`.
- **Clouds over the sky.** The atmosphere sky pass (Sky stage) has already added
  the sky radiance, planet and sun disk to far-plane pixels, so the cloud
  composite `scene * T' + inscatter` attenuates and covers the sky behind it. A
  sun disk behind thick cloud is dimmed by `T`. With `with_atmosphere` both use the
  same planet and share its horizon.
- **Clouds and geometry (depth).** Geometry nearer than the layer entry hides
  the clouds exactly (pixel unchanged); geometry inside the layer limits the
  march so clouds partially cover it; geometry beyond the layer (or at the far
  plane) is fully covered by them. The pixel's scene colour is the aerial-
  perspective-tinted geometry, so a distant mountain behind a cloud is tinted
  first and the cloud then covers that.
- **Aerial perspective and fog over the clouds.** The atmosphere's aerial
  perspective is not applied again to the cloud itself; the `fade_distance` is its
  stand-in. The fog, in contrast,
  is applied *after* the clouds, so the fog medium nearest the camera sits in
  front of them: the fogged result is `fog(clouds(sky or geometry))`. The fog
  distance of a sky pixel is its `sky_distance`, and of geometry its depth
  distance, i.e. the fog is not integrated over the cloud distance. Both orders
  are well-formed `scene * T + S` compositions; this one matches the nearest-
  medium-last rule the fog slice adopted, and a readback test pins that the order
  is observable.
- **Water and underwater.** As for the fog, the desktop adapter sets no clouds
  for a view whose camera is under a water surface (the water pass owns the
  view), using the same `camera_underwater` test. Pinned by the desktop test
  `a_submerged_camera_gets_no_clouds`.
- **Large worlds.** Camera position is summed in `f64` (`absolute_position`);
  the camera height above the layer base and the wrapped noise origin are
  computed in `f64` before narrowing, and altitudes are absolute.
- **Ray directions and distance** share `scatter.wgsl` with the atmosphere and
  fog: the near-plane point of the (jittered) inverse projection, euclidean
  distance for perspective views. Jittered temporal views march the shifted ray
  (a readback test fails if the jitter is ignored). Orthographic views use the
  view axis as direction from the camera position, which is an approximation.

## Authored settings

`Camera3D.clouds` (absent or `null` = off; `{}` = the defaults), enabling
`engine.clouds` unless `render_features["engine.clouds"]` is `false` (an
explicit override wins, as for the fog and the atmosphere), and with a `shadow_strength`
above zero `engine.clouds.shadows` in the same way. It is a camera
setting like the fog and the atmosphere because the effect depends on the
camera position, the camera's ambient and the per-camera feature overrides, and
there is one sky per view. Unknown fields are rejected and every range is
validated when the camera loads, before any GPU work.

| Field | Default | Range | Meaning |
| --- | --- | --- | --- |
| `base_altitude`, `top_altitude` | 1500, 3500 | within +-1e7 m, top above base by 1..1e5 m | World altitudes of the layer |
| `density` | 0.004 | 0..1 /m | Extinction at full density (0 disables) |
| `coverage` | 0.5 | 0..1 | Cloud fraction (0 disables) |
| `albedo` | [1, 1, 1] | 0..1 | Scattering albedo |
| `anisotropy` | 0.6 | -0.99..0.99 | Forward lobe of the phase |
| `sun_intensity`, `ambient_intensity` | 1, 1 | 0..1000 | Light multipliers |
| `multiple_scattering` | true | bool | Wrenninge approximation |
| `noise_amount` | 1 | 0..1 | `mix(1, fbm, amount)`; 0 is a uniform layer |
| `noise_scale` | 1500 | 1..1e6 m | Base noise cell |
| `noise_octaves` | 3 | 1..4 | Fractal octaves |
| `noise_seed` | 0 | u32 | Noise pattern |
| `wind` | [0, 0, 0] | +-200 m/s per axis | Noise advection with the scene clock |
| `max_distance` | 40000 | 1..1e6 m | Farthest march distance |
| `fade_distance` | 0 | 0..1e7 m | Horizon fade (0 = off) |
| `primary_steps` | 48 | 1..96 | View-ray samples |
| `light_steps` | 6 | 1..12 | Sun-ray samples per view sample |
| `light_distance` | 800 | 1..1e5 m | Length of the sun march |
| `planet_radius` | 0 | 0, or 1e3..1e8 m | Planet the layer curves around; 0 is flat. An `atmosphere` on the camera replaces it with its own |
| `shadow_strength` | 0 | 0..1 | Share of the direct sunlight an opaque cloud removes from surfaces and fog; 0 turns the shadows off |
| `shadow_distance` | 10000 | 100..1e5 m | Reach of the shadow map around the camera; a texel is `shadow_distance / 256` metres (39 m) |

### What changes for existing scenes

- Without clouds nothing changes.
- Clouds without an atmosphere render as before: the layer stays flat and casts no shadow
  until `planet_radius` and `shadow_strength` are set.
- **Clouds with an atmosphere change**: the layer curves around the atmosphere's planet,
  so it reaches lower toward the horizon and is hidden behind it, and each part of a cloud
  gets the sunlight of its own altitude instead of the camera's. High clouds are brighter
  and less red under a low sun and stay lit a little after sunset. Set
  `render_features["engine.atmosphere"]` and the aerial one to `false` to get the flat
  layer back, or do not link the controls in another host.

## Performance bounds

Per pixel at most `primary_steps` (96) view samples, each costing up to
`light_steps` (12) sun samples, each sample up to 4 octaves of value noise (8
hashes per octave): worst case 96 x 13 x 4 noise evaluations. The defaults are
48 x 7 x 3. With an atmosphere each view sample also reads its transmittance table
once. The shadow map costs at most 512 x 512 x 48 evaluations of the noise per view and
frame and 2 MiB, and one texture read per lit fragment, light and froxel; without
`shadow_strength` none of that exists. No timings have been taken. Pixels whose ray misses the layer, is hidden by nearer geometry or
sees only empty (coverage-clipped) space cost one or a few noise evaluations;
the march exits early at `T < 0.01`. **The pass runs at full render
resolution.** A reduced-resolution cloud buffer with a bilateral upsample was
left out: it needs its own target management and depth-aware upsampling, and
the bounded step counts are the supported lever. Temporal reprojection
(accumulation across frames with the pass jitter) is a follow-up; the march has
no per-pixel step offset, so coarse `primary_steps` show banding on grazing
rays rather than noise.

## Limits (honest list)

- **Curvature** bends the layer, not the scene: the ground of a game world stays flat,
  and the noise is not bent. `max_distance` still ends long grazing rays.
- **Cloud shadows** come from one map without cascades: `shadow_distance` trades reach
  for sharpness. Inside the layer the optical depth is spread evenly between the first and
  the last cloud on the way to the sun. Shadows on the light of the sky, on water that
  does not use `engine::lighting`, on the clouds themselves beyond `light_distance` and on
  the sprites of a 2D scene are missing. Ray-traced reflections and global illumination
  light their hits without them.
- **Light shafts** exist only in `engine.fog` with a froxel grid, at most as far as that
  grid reaches (100 m in the desktop host); clouds cast none into the atmosphere's
  aerial perspective.
- **The planet's shadow** on the clouds has the width of the sun's disk; the air between
  the planet's edge and the cloud does not blur it further.
- **Only the first directional light** scatters and casts cloud shadows; the ambient is
  the flat view ambient, not the IBL or the sky, so clouds after sunset are lit by
  `ambient` alone.
- **Opaque and sky pixels only.** Transparent geometry (glass, particles, the
  water surface) is drawn after `OpaqueEffects` and is neither covered nor
  hidden by the clouds; a particle in front of a cloud looks right, one behind
  it does not.
- **Aerial perspective on the cloud itself** is approximated by
  `fade_distance` only; fog is not integrated over the cloud distance.
- **Noise** is the fog's periodic 1024-cell value noise (fractal): repeats every
  `1024 * noise_scale` metres, no curl or erosion noise, no weather map.
- One cloud layer per camera; no weather system, no volumes, no per-object
  density.
- The cutoff makes nearly opaque pixels up to one step brighter than the exact
  transmittance (below 1 % of the background).
- `Rgba16Float` quantisation applies (GPU comparisons used 1.5 to 4 percent
  tolerance against the `f64` reference).

## Parameters later slices can reuse

- `clouds::{extinction, march, composite, source, light_depth}` are the CPU
  twins of the shader; `fbm`, `profile`, `remap` and `slab_transmittance` are
  the building blocks.
- `Shell` is the geometry of the layer, `CloudFrame::sun_share` the sunlight at a height,
  and `sun_depth` and `sun_visibility` are the reference of the shadow map.
- `clouds_medium.wgsl` holds everything a pass needs to sample the layer; temporal
  accumulation can reuse the view jitter and `CloudUniform`.

## Tests

CPU (`cargo test -p engine-render-pipeline --lib clouds`, `-p engine-project
--test rendering -- render_clouds::`, `-p engine-desktop --lib renderer::clouds`):

- settings ranges and non-finite rejection (base at or above top, thickness
  bounds, coverage, density, steps, octaves, wind, distances), frames/controls
  independence and rejected-set safety, uniform layout, feature
  stage/order/defaults (after SSR and aerial, before fog and transparents, either
  registration order), shader composition and naga validation;
- model: the profile integrates to 0.75, coverage remap and extinction stay in
  range and are monotone in coverage, fractal noise determinism / range /
  periodicity / seed, layer intervals, the constant slab matches the closed form
  (densities and slants), coverage lowers the transmittance, geometry limits and
  hides the march, the step cap and early exit, forward scattering, sun
  intensity and horizon, self-shadowing (base darker than top, light depth falls
  with height), multiple scattering, albedo, wind equals a moved camera, zero wind
  static, the horizon fade;
- planet and air: rays end on the spheres of the shell and at the planet, a large planet
  equals a flat layer, the sun sets later at altitude, an atmosphere reddens low clouds
  more than high ones, clouds above a thin atmosphere lose light only to rays that cross
  it, controls follow the atmosphere of their view;
- shadow map: the grid moves in whole texels, the lookup inverts the placement, a low sun
  or zero strength casts nothing, uniform sizes against the shader;
- project: authored JSON to runtime to snapshot round trip, enabling and
  precedence, every range rejected, scene clock follows ticks, closed schema whose
  defaults equal the struct's; desktop adapter: position and clock mapping, field
  mapping, disabled feature, invalid settings.

GPU (RTX 5080, ignored tests): `cargo test -p engine-render-pipeline --test
gpu_clouds -- --include-ignored --test-threads=1`:

| Test | Asserts |
| --- | --- |
| `a_constant_slab_matches_the_closed_form_transmittance` | wall transmittance equals `exp(-density * 150 / dy)` within 1.5 % across densities and pitches; more density, lower transmittance; camera inside and above the layer; rays away from the layer unchanged |
| `coverage_and_noise_match_the_cpu_march_and_lower_the_transmittance` | GPU equals the CPU march (4 %) at several coverages; more coverage lowers mean transmittance; zero coverage is the plain wall; the noise is rough, seeds and octaves differ; a camera billions of metres away with a long time and a high layer through the origin still match |
| `sunlight_scatters_forward_and_follows_the_sun` | toward the sun is 1.5x brighter than away (silver lining), matches the reference, follows azimuth (mirror-symmetric) and elevation, a sun below the horizon plane lights nothing, intensity scales it, no light means none, ambient-only is albedo-tinted |
| `self_shadowing_makes_the_base_darker_than_the_top` | a camera below the layer (sees the base) is darker than one above (sees the sunlit top), both match the reference; a short light march misses the shadow; single scattering is darker than multiple |
| `geometry_occludes_the_clouds_and_clouds_cover_distant_geometry` | a wall nearer than the layer is unchanged, one beyond it is covered and matches, one inside is partial; clouds on the empty sky; rays that miss the layer stay black |
| `clouds_composite_over_sky_and_aerial_perspective_and_under_fog` | with the atmosphere sky and aerial perspective in the scene, the clouds are composited over exactly that colour, the fog is applied over the cloud result, and the opposite order would be a visibly different image |
| `wind_advects_the_clouds_with_the_scene_clock` | time moves the pattern, advecting equals moving the camera against the wind (< 5e-4), reverse wind differs, +x wind slides the pattern right and -x left, zero wind static for any time, same time same image |
| `disabled_or_unconfigured_clouds_are_identical_to_a_pipeline_without_them` | feature off, no settings, zero density and zero coverage are bit-identical to a pipeline without it; re-enabling restores the clouds |
| `resize_two_views_and_forget_view` | targets recreate on resize, two views keep their settings apart, `forget_view` drops the state |
| `jittered_views_march_the_shifted_ray` | jittered rays match the reference; an unshifted shader would miss at least 20 pixels |
| `clouds_shadow_the_ground_like_the_reference` | a lit floor below broken clouds is dimmed by the reference's visibility (within 0.04), also with wind, a far origin, a lower sun and a curved layer; a uniform layer gives the closed form at half strength |
| `points_inside_the_layer_see_only_the_clouds_above_them` | floors at four heights through the layer brighten up to full light above it |
| `cloud_shadows_leave_everything_else_alone` | no strength, no coverage and no settings are bit-identical to a pipeline without clouds; ambient light stays in the shade; ground beyond the map is lit |
| `light_shafts_between_the_clouds_reach_the_froxel_fog` | fog in front of a black wall has the opacity-weighted visibility of the reference (within 0.05) and differs across the image |
| `a_curved_layer_reaches_down_to_the_horizon` | a level ray meets the curved layer but not the flat one, rows below the horizon stay black, small and Earth-sized planets and a camera above match the reference |
| `the_air_and_the_planet_attenuate_the_sun_at_the_altitude_of_the_clouds` | clouds over an atmosphere match the reference with the sun high, low and below the horizon; a low sun reddens low clouds more than high ones, and after sunset only the high layer glows |
| `above_a_thin_atmosphere_only_rays_that_cross_it_lose_light` | clouds 7 km above a 1 km atmosphere match the reference with the sun below the horizontal: white while its rays pass above the air, red once they cross it |

`cargo test -p engine-desktop --test gpu_clouds -- --include-ignored
--test-threads=1`: authored clouds end to end (reference match over a wall and
the empty sky, a near wall hides them, rebasing, disable/enable bit-exactness,
resize), the scene clock driving the wind through real runtime ticks, and the
submerged camera getting no clouds.
