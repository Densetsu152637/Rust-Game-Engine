# Atmosphere: sky and aerial perspective

Status: implemented. The single-scattering version was GPU-tested on Windows / RTX
5080 (Vulkan); the lookup tables, multiple scattering and sun reddening of node
`fx-atmosphere-luts`, and the sky light, blended surfaces and several suns of node
`fx-atmosphere-integration`, were tested on it with their release trains. First of the
stage 9 "atmosphere, fog, clouds" slices (node `render-round2` of the [engine roadmap](plans/engine-roadmap.md), dependency
item 5). It covers the **sky, the planet below the horizon, the sun disks, aerial
perspective on opaque and blended meshes, the light of the sky on surfaces** and the
reddening of direct sunlight on them, for up to four suns. Fog is the next slice
([rendering-fog.md](rendering-fog.md): `engine.fog`, ordered after
`engine.atmosphere.aerial`, sharing this model's sun lookup and Cornette-Shanks
phase through `wgsl/scatter.wgsl`); clouds are implemented too
([rendering-clouds.md](rendering-clouds.md): `engine.clouds`, ordered after
`engine.atmosphere.aerial` and before `engine.fog`, composited over this sky).
This document marks the parameters they build on.

## What exists

Four built-in features in `engine-render-pipeline` (`atmosphere` module, shaders
`wgsl/atmosphere*.wgsl`), all disabled by default:

| Feature | Stage | Does |
| --- | --- | --- |
| `engine.atmosphere` | `Sky` | Adds sky radiance (all scattering orders), the Lambertian planet and the sun disks to pixels whose depth is still at the far plane. |
| `engine.atmosphere.aerial` | `OpaqueEffects` | Replaces opaque scene colour by `colour * transmittance + in-scatter` along the pixel's view distance. |
| `engine.atmosphere.lighting` | `Prepare` | Renders the sky around the camera into maps that light surfaces: ambient, image-based lighting and reflections ([below](#sky-light-on-surfaces)). |
| `engine.atmosphere.aerial.volume` | `Prepare` | Renders the aerial perspective of the view into a volume that blended meshes read ([below](#blended-surfaces)). |

The last two follow the first two: a view that enables `engine.atmosphere` also runs
`engine.atmosphere.lighting`, and one that enables `engine.atmosphere.aerial` also
`engine.atmosphere.aerial.volume`, unless it sets that feature itself. The pipeline status
of a headless run (`preview_pipeline_status`) applies the same rule.

The host feeds them through a cloneable `AtmosphereControls` handle: per view,
`AtmosphereFrame { settings, camera_altitude, sun_irradiance }`. A view without an entry draws
nothing even if its features are enabled, and a view with the features disabled
ignores its entry, so **absent settings give byte-identical output to a pipeline
that never registered the features** (checked by a readback test). The desktop
host registers the features at pipeline creation and fills the handle from
`Camera3D.atmosphere`; `register_features(&mut registry, &controls)` does the
same for any other host.

The suns are the view's **first four directional lights** (`MAX_SUNS`), in list order;
`engine_lights[0]` is also the sun of the fog, the clouds and `engine_screen_shadow`.
The direction of each comes from the light list. Its colour and intensity come from
its entry of `sun_irradiance` when the host called `attenuate_sun` (the authored light
before attenuation), otherwise from the light. Both are in shading units
(`lux * lighting.exposure`), so the sky is in the same unit system as lit surfaces and
needs no separate calibration. The light of the suns adds up; each draws a disk of
`sun_angular_diameter`. Further directional lights only light surfaces, unattenuated.
With no directional light every pass does nothing (the sky stays at the background,
geometry is unchanged).

### Sunlight on surfaces

Air removes blue light first, so a low sun is red on the ground too. A host calls
`AtmosphereFrame::attenuate_sun(&mut lights)` on the frame's light list before
anything reads it. It multiplies the colour of **every sun** by the share of its light
that reaches the camera's altitude: the transmittance to space toward the sun, times
the part of the sun's disk above the geometric horizon (so the light fades over the
sun's angular diameter instead of switching off). The unattenuated irradiance stays in
`AtmosphereFrame::sun_irradiance` and reaches the atmosphere shaders through their
uniform, so the sky and its light on surfaces are not attenuated twice. The light stays
in the list, with colour zero after sunset. A host that does not call it gets the
authored light on surfaces.

The desktop host calls it for every view with an active atmosphere (settings present
and at least one of the two features enabled, `intensity` above zero). There is one
value per view: a mountain top and a valley seen by one camera get the same sun
colour. Everything that reads the light list sees the attenuated suns: opaque and
blended meshes, ray traced effects and `engine.fog`. `engine.clouds` uses the
unattenuated sun and applies the air at the altitude of each part of the cloud.

### Sky light on surfaces

`engine.atmosphere.lighting` integrates the radiance of the sky and the planet (32
steps per direction and sun, no disk: the directional light is the sun's reflection)
into a 63 x 63 octahedral map around the camera, every frame (an odd number, so that
the folds of the map lie on texel centres). It filters that map with
64 samples per texel into five maps for GGX lobes of roughness 0 to 1 and one of the
cosine-weighted mean. `engine::lighting` adds them where a surface has no other
environment:

- **Ambient.** The mean radiance the surface faces, times its diffuse colour and
  `1 - Fresnel`, is **added** to the camera's constant `lighting.ambient`. It reaches
  everything shaded through `engine_indirect_lighting`: built-in meshes, terrain,
  foliage, physics surfaces and lit particles.
- **Reflections.** The map for the surface's roughness in the mirror direction, times
  the split-sum environment BRDF. `engine.ssr` replaces it where a screen-space ray
  hits and keeps it as the fallback where none does.
- **Image-based lighting.** With a `lighting.indirect` asset the sky stands in for a
  missing global environment and blends with the local probes like one. An authored
  global environment is used instead of the sky, never together with it.

Ambient occlusion darkens the diffuse part. Nothing else shadows the sky: it also
lights closed rooms, unless a local probe covers them, a [baked lightmap](rendering-lightmaps.md#scenes-with-an-atmosphere)
holds the shaded sky light of the mesh, or `render_features`
`"engine.atmosphere.lighting": false` turns it off. Screen-space or ray-traced global
illumination and reflections replace it where they provide a value.

### Blended surfaces

Blended meshes are drawn after `engine.atmosphere.aerial` and are not in the depth
buffer. `engine.atmosphere.aerial.volume` therefore marches 64 x 64 columns over the
screen and stores, at 32 distances, the light scattered between the camera and that
distance and the transmittance. The distances grow quadratically up to the far corners
of the frustum (at most 1000 km after `aerial_perspective_scale`). The built-in
material applies `colour * transmittance + in-scatter` for its own distance to blended
meshes, lit or unlit, **before** the alpha: the light between the camera and the
background is already in the background. Between two distances it assumes exponential
extinction and a constant source.

A custom material shader does the same for a blended mesh by passing its final colour
through `engine_aerial_perspective(color, world, input.position.xy)`; `maps.w` is 1
for a blended mesh. The function returns the colour unchanged without an atmosphere.

### What an atmosphere changes

**What changes for a scene that authors an atmosphere** (scenes without one render
as before): the sky and the aerial in-scatter are brighter (a clear zenith by about
half at 45 degrees sun elevation), more so over a bright `ground_albedo`; and
surfaces receive the sun through the air, about `[0.94, 0.87, 0.76]` of it at the
zenith, `[0.71, 0.46, 0.22]` at 10 degrees and nothing after sunset. Surfaces also
receive the light of the sky, so their shaded sides are no longer black without
`ambient`, and blended meshes fade into the distance. The second to fourth directional
lights are suns: they draw a sky and a disk and are attenuated like the first, so a
fill light that shines upward no longer reaches surfaces; use `ambient`, the sky or a
local light instead. `lux` is
therefore the sun **above the atmosphere**. A scene that already authored a dim, red
sun for its sunset should author the plain sun again.

## Model

Rayleigh, Mie and ozone in a spherical shell, after Hillaire, "A Scalable and
Production Ready Sky and Atmosphere Rendering Technique" (2020): single scattering
plus an isotropic approximation of every higher order, read from lookup tables.

- Medium: Rayleigh scattering (per-channel `beta_R`, density `exp(-h/H_R)`), Mie
  scattering and absorption (`beta_M`, `exp(-h/H_M)`, Cornette-Shanks phase with
  anisotropy `g`) and ozone absorption (a tent-shaped layer: density
  `max(0, 1 - |h - centre| / width)`). Defaults are Earth-like (Hillaire 2020:
  Rayleigh `[5.802, 13.558, 33.1]e-6`, `H_R = 8 km`, Mie `3.996e-6` scattering and
  `0.444e-6` absorption, `H_M = 1.2 km`, `g = 0.8`, ozone `[0.65, 1.881, 0.085]e-6`
  at 25 km, planet radius 6360 km, top 6460 km).
- View ray: `L = integral T(0..t) * (S1(t) + Sm(t)) * E_sun dt` with
  `S1 = (beta_R rho_R P_R + beta_M rho_M P_M) * T_sun` and
  `Sm = (beta_R rho_R + beta_M rho_M) * Psi`. `T_sun` is the transmittance from the
  sample to the top of the atmosphere along the sun direction, 0 if the planet
  blocks that ray (the terminator is a hard threshold; the sun disk's angular size
  is not integrated into the shadow). `Psi` is the multiple-scattering table.
- 32 view steps (sky) or 16 (aerial). Step edges are spaced quadratically so the
  dense low atmosphere gets the small steps; inside a step the source is constant
  and extinction exponential, which removes the usual dark/bright banding of plain
  Riemann sums.
- Ground: a ray that reaches the planet adds `T * albedo / pi * E_sun * N.L *
  T_sun` (Lambertian, sun-lit side only).
- Sun disk: radiance `E_sun / solid_angle * T` inside the angular radius, only
  for rays that do not hit the planet. The soft 20 % limb's coverage is divided
  by `SUN_DISK_NORMALISATION` = 0.812 (the fraction of the full disk's solid
  angle it covers, single-sourced into the shader), so the disk
  carries the full attenuated sun irradiance (a unit test integrates it). Clamped
  to 60 000 so `Rgba16Float` never receives infinity.

### Lookup tables

All are `Rgba16Float` textures drawn by fullscreen passes and read through one
linear, clamped sampler. Texel centres sit on both ends of every axis.

| Table | Size | Axes | Holds | Rendered |
| --- | --- | --- | --- | --- |
| Transmittance | 256 x 64 | distance to the top of the shell (between its shortest and its horizon value); altitude, as horizon distance | transmittance to space, 40 steps | when the view's medium changes |
| Multiple scattering | 32 x 32 | sun cosine, signed square root (dense at the horizon); altitude, as horizon distance | `Psi`: 64 directions of 20 steps, including light reflected by the ground, times the geometric series `1 / (1 - f)` with `f` at most 0.98 | with the transmittance |
| Sky view, 3 targets, one layer per sun | 192 x 128 | azimuth from the sun, 0 to pi; zenith angle, 64 rows above and 64 below the horizon, both dense at the horizon | Rayleigh plus multiple scattering; Mie without its phase function; transmittance | every frame, per view, by `engine.atmosphere` |

- The **sky pass** reads the sky-view table and applies the Mie phase, the ground
  and the sun disk per pixel, so neither a sharp forward peak nor the disk is
  blurred by the table, and filtering never mixes the two sides of the horizon. A
  camera above the atmosphere integrates its rays per pixel instead: from there the
  shell covers too few rows.
- **Aerial perspective** marches its 16 steps per pixel and reads the transmittance
  and multiple-scattering tables.
- The tables belong to the view (`AtmosphereControls::luts(gpu, view)` returns
  them, baking on first use). They depend on the medium only, not on the camera, the
  sun, `intensity` or the aerial scale. A bake is its own queue submission, so a
  frame that fails later cannot leave half-made tables behind. Clearing the
  settings or forgetting the view releases them.
- The tables and the two passes that draw are render passes, with at most 13 sampled
  textures in one fragment stage (eight of them the `engine::view` group) and 24 bytes
  of colour attachments per sample. The two Prepare features are compute passes that
  write one `Rgba16Float` storage texture each. All stay inside wgpu's default limits.
- The sky maps and the aerial volume are slices of one 64 x 64 x 70 `Rgba16Float` 3D
  texture per view, bound in the `engine::view` group (binding 12, with a uniform at 11
  and a sampler at 13). It is allocated while one of the two features is enabled in the
  view; otherwise a 1x1x1 placeholder is bound and the uniform is zero.

### Precision

Planetary radii are far beyond what an `f32` can subtract: the shader never
computes `|P| - R`. With `u = |P|^2 - R^2 = a(2R + a) + 2(R + a) d.y t + t^2`
(`a` the camera altitude, `d.y` the ray's vertical cosine) the altitude is
`u / (|P| + R)`. Ray/sphere intersections use `(H - h)(2R + H + h)` for the
shell. `atmosphere/model.rs` and `atmosphere/reference.rs` are the same algorithm in
`f64`, with CPU twins of the two baked tables (`SkyModel`) but no sky-view table; they
are the oracle of the unit tests and the GPU comparisons (a test checks the
formulation against the direct radius difference). Altitudes above 1e12 m clamp there,
so no square leaves the `f32` range.

### Placement decisions

- **Sky in the Sky stage, additive.** The pass rasterizes at depth 1.0 with a
  `LessEqual` test, so only pixels still at the far plane are touched, and adds
  into the HDR colour. The background is not attenuated, so a custom Sky feature
  such as stars shows through only if it is registered **earlier** (features of one
  stage run in registration order unless constrained) and itself writes or adds;
  a non-additive sky registered later overwrites the atmosphere. Depth is not
  written.
- **Opaque aerial perspective in `OpaqueEffects`.** It needs a per-channel transmittance
  multiply of existing colour, which fixed-function blending cannot do without
  dual-source blending, so it is a ping-pong full-screen pass
  (`opaque_effect_io`) that reads colour and depth. Far-plane pixels pass through
  untouched. It therefore runs after `Sky` and before `Transparent`.
- **Aerial perspective after decals and SSR.** `engine.atmosphere.aerial` is
  constrained `.after("engine.ssr")` (and `engine.decals` is `.before("engine.ssr")`),
  so the `OpaqueEffects` order is `engine.surface_material`, `engine.decals`,
  `engine.ssr`, `engine.atmosphere.aerial` (then `engine.fog`, see
  [rendering-fog.md](rendering-fog.md)). Decals therefore change what SSR
  reflects, and the combined image, reflections included, is then attenuated and
  tinted by the view distance of each reflecting surface pixel. The reflected
  ray's own path is not integrated: the reflection is fogged as part of the
  reflecting surface, not by its own (longer) travelled distance. Pinned by the
  registration-order unit test and by `aerial_perspective_fogs_the_reflection_after_ssr`
  in `engine-render-pipeline/tests/gpu_ssr.rs` (transmittance of the reflected
  radiance below one and bluer light attenuated more, with SSR and aerial both on).
- **Distance** is the euclidean view-space distance of the depth sample
  (orthographic views: the view-axis depth), times `aerial_perspective_scale`,
  clipped to the atmosphere exit and to the planet.
  The planet clip starts to apply as soon as the scaled path reaches the surface:
  a downward ray (vertical cosine `d.y < 0`) from altitude `a` is cut at roughly
  `a / |d.y|` metres, so at low altitude a geometry distance times
  `aerial_perspective_scale` beyond that gets no extra tint (a camera 3 m up looking
  45 degrees down stops accumulating after about 4 m, however large the scale).
  Rays at or above the horizon are only clipped by the atmosphere exit.
  Blended meshes obey the same clip: the columns of the volume run on past the planet,
  so that they interpolate across the horizon, and `engine_aerial_perspective` cuts the
  distance it looks up.
- **Large worlds.** The shader only needs the camera's **absolute altitude** (a
  horizontal move does not change a locally spherical sky). The host computes it
  as `applied_origin.y + camera.y` in `f64` (`absolute_altitude`) so floating
  origin rebasing never changes the sky; altitudes below the surface clamp to the
  surface (there every downward ray shows the planet; aerial perspective keeps the
  full distance, because scene geometry may lie below `y = 0`). World `y = 0` is sea level / planet surface, 1 world unit is 1 metre.
- **Ray directions** come from the near-plane point of the (jittered) inverse
  projection, which stays exact for any far plane; orthographic views look
  along view `-Z`.

## Authored settings

`Camera3D.atmosphere` (absent or `null` = off; see `project-format.md`). Setting
it turns the features on for that camera's view; `render_features`
`engine.atmosphere`, `engine.atmosphere.aerial`, `engine.atmosphere.lighting` or
`engine.atmosphere.aerial.volume` = `false` disable a pass individually and win over
the automatic enable. It lives on the camera, like the
other per-view effects, so editor viewports and split screens can differ.

| Field | Default | Range | Meaning |
| --- | --- | --- | --- |
| `planet_radius` | 6 360 000 | 1e3..=1e8 m | surface at world `y = 0` |
| `atmosphere_radius` | 6 460 000 | 100 m..=1e7 m above the planet | top of the shell |
| `rayleigh_scattering` | `[5.802e-6, 13.558e-6, 33.1e-6]` | 0..=0.01 /m per channel | |
| `rayleigh_scale_height` | 8000 | 1..=1e6 m | |
| `mie_scattering`, `mie_absorption` | 3.996e-6, 0.444e-6 | 0..=0.01 /m | |
| `mie_scale_height` | 1200 | 1..=1e6 m | |
| `mie_anisotropy` | 0.8 | -0.99..=0.99 | forward peak around the sun |
| `ozone_absorption` | `[0.65e-6, 1.881e-6, 0.085e-6]` | 0..=0.01 /m | |
| `ozone_center_height`, `ozone_width` | 25 000, 15 000 | 0..=1e7, 1..=1e7 m | |
| `ground_albedo` | `[0.3; 3]` | 0..=1 | planet seen below the horizon, and the light it reflects into the air |
| `sun_angular_diameter` | 0.0093 | 0..=0.5 rad | 0 hides the disk (as does anything up to 2e-6) |
| `intensity` | 1 | 0..=1000 | multiplies the sun irradiance; 0 skips every pass |
| `aerial_perspective_scale` | 1 | 0..=1000 | multiplies geometry distance; 0 disables aerial perspective |

Non-finite or out-of-range values fail validation (`camera3d.atmosphere.invalid`)
before any GPU work, in `Camera3D::validate`, again in the desktop adapter and in
`AtmosphereControls::set`; a rejected set leaves the previous state. The schema
(`describe_component` for `Camera3D` over MCP) documents every field.

## Aerial perspective and other surfaces

- Opaque built-in meshes (and anything else written to depth in `Opaque`) get
  aerial perspective from the full-screen pass, blended meshes with the built-in
  material from the volume ([Blended surfaces](#blended-surfaces)). **Particles, water,
  fluids and blended meshes with a custom shader** that does not call
  `engine_aerial_perspective` get none. The [height fog](rendering-fog.md#other-surfaces)
  also covers the water surface.
- Direct sunlight on surfaces is reddened on the CPU, once per view
  ([Sunlight on surfaces](#sunlight-on-surfaces)).
- Pixels showing the sky receive no aerial perspective; opaque geometry that is
  exactly at the far plane is treated as sky.

## Limits (honest list)

- **Higher scattering orders are approximate**: isotropic, and from a small table.
  The ground below the horizon is lit by the direct sun only, so it is black when the
  sun is below it, and the planet's shadow has a hard edge.
- Opaque geometry does not use the aerial volume: its pixels still march 16 steps per
  sun. No performance numbers have been taken.
- The sky-view table is least accurate for a camera near the top of the atmosphere
  looking at the limb, where a few rows span the whole shell.
- The aerial volume has 64 x 64 columns: across a very sharp Mie peak
  (`mie_anisotropy` near 1) or a very wide view a blended surface is a little smoother
  than an opaque one.
- The sky light is one environment per view, seen from the camera, without clouds, fog
  or the shadows of geometry. Its horizon is as sharp as the 63 x 63 map, about three
  degrees. Water reads the constant ambient only, and the ray-traced reflections and
  global illumination use their own sky for rays that hit nothing.
- Surfaces get one colour per sun and view, evaluated at the camera's altitude; seen from
  above the atmosphere, ground lit by a low sun is not reddened.
- At most four suns, all with the same disk size; local lights are not scattered. The
  fog's beam and the clouds use the first one only. The clouds shadow surfaces and the
  froxel fog ([rendering-clouds.md](rendering-clouds.md#shadows-and-light-shafts)) but not
  the air of this model, and the planet's shadow in it has no penumbra.
- Planet curvature is assumed (a flat game world is dressed with a spherical sky);
  geometry beyond the planet horizon is clamped to the horizon path length.
- The camera altitude is per view; a camera moving far horizontally does not move
  around the planet.
- `Rgba16Float` quantisation applies to the image and the tables (GPU comparisons use
  2 to 6 percent tolerance against the `f64` reference).

## Parameters later slices can reuse

- `scatter.wgsl` (the Cornette-Shanks phase, the pixel ray, the view distance and
  the sun lookup) was split out of this model and is now shared with the fog slice
  ([rendering-fog.md](rendering-fog.md)) and the clouds ([rendering-clouds.md](rendering-clouds.md)).
- Height fog is implemented with its own exponential-height density and analytic
  integral (`fog` module); it does not reuse `atm_march`, whose density is
  planetary. The fog is a separate medium composed after aerial perspective.
- Wind and cloud layers: the fog slice added the world-space, wind-advected noise
  and a scene-clock input (`SceneRenderFrame::scene_time`); the cloud layer reuses
  them. In a view with an atmosphere the clouds curve around this planet and read the
  transmittance table for the sun at their altitude (`AtmosphereControls::luts`,
  `atm_transmittance` in `wgsl/atmosphere.wgsl`).
- `aerial_perspective_scale` is the stylisation knob; the fog has its own density.

## Tests

CPU (`cargo test -p engine-render-pipeline --lib atmosphere`, `-p engine-project
--test rendering -- render_atmosphere::`, `-p engine-desktop --lib renderer::atmosphere`):

- settings ranges and non-finite rejection, controls independence and
  rejected-set safety, uniform layout, feature stage/order/defaults, shader
  composition and naga validation;
- tables: transmittance vs a fine direct integral, ground and medium feeding the
  multiple scattering, day and twilight brighter than single scattering, extreme
  media finite, WGSL bindings and uniform size vs the Rust side;
- sunlight: reddens toward the horizon, fades with the disk, the first four
  directional lights change and no other, the sky keeps the unattenuated irradiance;
- surface inputs: the volume reaches the far corners of the frustum and stays in range,
  the layouts of the shader and Rust sides agree;
- model: height formulation vs direct radius, phase normalisation, vertical
  optical depth vs the exponential integral, transmittance monotonic in length
  and blue removed first, atmosphere/planet intersections, planet blocking the
  sun, noon zenith bluer than the horizon, low sun red, Mie forward peak, sun
  disk energy, albedo and density scaling, aerial growth and convergence to the
  sky colour;
- project: authored JSON to runtime to snapshot round trip, feature enabling
  and precedence, closed schema; desktop adapter: altitude sums the applied
  origin in `f64`, disabled/absent clears the view, invalid settings fail early.

GPU (ignored, real adapter, `-- --ignored --test-threads=1`):

- `engine-render-pipeline/tests/gpu_atmosphere.rs`: both baked tables read back and
  compared texel by texel for two media; every pixel of six views (day, sunset,
  twilight, 500 m, 30 km, altitude 0) vs the reference; a dusk zenith and a `g = 0.98`
  haze peak; an attenuated light leaves the sky alone; eight sky pixels within 4 %
  of the reference; feature off, no settings and no sun all identical to a
  pipeline without the features; zenith bluer than the horizon; sunset redder
  toward the sun than away and than noon; brightest pixel is the sun disk
  (200 times the sky, bounded) and the sky beside it matches the Mie peak, no disk
  at diameter 0; Rayleigh x3 and intensity x4 scale as predicted; ground albedo
  shows below the horizon and brightens the sky above it as the reference says; 30 km altitude and orbit match the reference;
  an opaque wall at 300 m, 3 km and 30 km matches `colour*T + L` and fades toward
  the sky colour, aerial off or scale 0 leaves it untouched, scale 50 tints it
  further; geometry hides the sky; two views of different size and sun, resize,
  and `forget_view` releasing the settings; orthographic views are finite;
  blended quads at 300 m, 3 km and 30 km match the reference with and without alpha and
  look like opaque ones; a rough wall and floor get the mean radiance of the reference
  sky and mirrors show it; the sky replaces a missing global environment and leaves an
  authored one alone; two suns add up in the sky and the air and are attenuated each by
  its own path; meshes without an atmosphere are identical to a pipeline without it;
  extreme media, altitudes and suns stay finite.
- `engine-desktop/tests/gpu_atmosphere.rs`: authored project JSON (camera,
  directional light, far wall mesh) through the runtime and `GpuRenderer`: sky and
  wall against the reference, sRGB output bluish, floating-origin equivalence
  (camera height vs applied origin give identical pixels), a 1e9 m origin stays
  finite, disabling via `render_features` restores the plain image and
  re-enabling restores the atmosphere exactly, the preview status lists all
  four features and keeps the ones the camera turned off; a lit wall gets the authored sun times the transmittance at 40 and 4
  degrees and no light 2 degrees below the horizon (sky light off), and more with the
  sky light on. The `Camera2D` logical size fixes the 3D viewport, so true size
  changes are covered by the pipeline-level resize test.
