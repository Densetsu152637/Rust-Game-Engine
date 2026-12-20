# Spatial audio and acoustics

Sound can be positioned, occluded, reflected and reverberated by an acoustic
world that the engine builds from your scene. The world is either the real 3D
meshes of the scene or a 3D proxy synthesized from a 2D game, plus explicit
acoustic-only volumes. The decision record, contracts and verification plan are
in [spatial-audio-design.md](spatial-audio-design.md); this page is the
authoring and integration guide.

Status: implemented across `engine-project` (components, world extraction,
runtime wiring, events, status, hooks), `engine-audio` (binaural, reverb, Doppler
DSP), `engine-acoustics` (world and CPU propagation), `engine-acoustics-gpu` (GPU
tiers), `engine-desktop` and `engine-tooling` (host wiring and the
`--acoustics-backend` option) and `engine-mcp` (inspect, query, bake). A failure
reports a coded `failed` state instead of faking success. Nothing here claims
perceptual parity with commercial middleware, and GPU claims hold only for what the
GPU tests measured. A runnable example is
[examples/acoustics-showcase](../examples/acoustics-showcase/README.md).

## Quick start

All components live in `Components.custom` of an entity, as `{"version":1,"data":{...}}`,
so they are editable with the MCP `component_set` tool and described by
`component_schema`.

```jsonc
// Anywhere in the scene; at most one per scene, no Transform needed.
"engine.AcousticEnvironment": {"version":1,"data":{}}
// The listener: the entity's world position and rotation.
"engine.AudioListener": {"version":1,"data":{}}
// A looping, positional sound on an entity.
"engine.AudioEmitter": {"version":1,"data":{"clip":"asset:hum","looped":true}}
// Optional: acoustic options for that emitter's voices.
"engine.AcousticSource": {"version":1,"data":{"radius_m":0.3}}
```

With no further setup every `MeshRenderer` mesh in the scene is acoustic
geometry (material `default`), the output is binaural, and reverb is fitted from
traced energy. World units are metres.

## Components

| Component | Needs | Purpose |
| --- | --- | --- |
| `engine.AcousticEnvironment` | nothing | Scene-wide switch, backend request, renderer, quality, air, geometry sources and the optional 2D proxy. At most one per scene (validation error otherwise). |
| `engine.AcousticMaterial` | `Transform` | Acoustic surface of this entity's mesh, volume or 2D footprint: a `preset` plus optional `absorption`, `scattering`, `transmission` overrides. |
| `engine.AcousticGeometry` | `Transform` | `mode` `static` (default), `dynamic` (pose updated every tick) or `exclude`; `mesh` substitutes a simplified acoustic mesh asset; `mask`. |
| `engine.AcousticVolume` | `Transform` | Acoustic-only `box` or `mesh` volume: `solid`, or a `room` shell with `open_faces` and an analytic RT60. `space: "proxy2d"` makes it a 2D footprint. |
| `engine.AcousticSource` | `Transform` | Per-source options for voices the entity owns (see below). |
| `engine.AudioEmitter` | `Transform` | Plays an `audio` asset from the entity. |
| `engine.AudioListener` | `Transform` | The audio listener pose. |

Authoring rules:

- Absorption, transmission and scattering are energy coefficients in `[0, 1]`
  for the eight octave bands 63, 125, 250, 500, 1000, 2000, 4000 and 8000 Hz.
  Transmission must not exceed absorption in any band.
- Band lists written for the former four-band layout (125, 500, 2000 and 8000
  Hz) still load. Each octave band takes the value interpolated linearly over
  log-frequency between the two nearest of the four values, and the end value
  outside them, so `[a, b, c, d]` becomes `[a, a, (a+b)/2, b, (b+c)/2, c,
  (c+d)/2, d]`; saving writes eight values. The rule keeps values in range and
  keeps transmission at or below absorption. Acoustic world documents of
  version 1 (four-band materials) are checked against their stored hash, then
  migrated the same way and resealed as version 2. Explicit air absorption
  (`air.absorption_db_per_m`, dB/m) is the exception: it grows roughly as a
  power of frequency, so it is interpolated as a power law between the four
  values (the 4 kHz band becomes the geometric mean of the 2 and 8 kHz values,
  where the linear rule would roughly double the true value) and the 63 Hz band
  extends the 125-500 Hz power law downwards; a zero value falls back to the
  linear rule. Band lists must have exactly 8 or 4 values. When both are given explicitly this is checked at
  edit time; an override against a preset's row is checked when the world is built.
- Preset names: `default`, `concrete`, `brick`, `plaster`, `wood`, `glass`,
  `metal`, `carpet`, `curtain`, `grass`, `water`, `absorber`, `reflector`.
  Each row cites its published source in `engine-acoustics`.
- Optional properties are simply absent when unset. The component catalog's
  schema subset has no `null`, so `proxy2d`, `geometry.asset` and similar are
  omitted rather than `null`, and `air.enabled: false` turns air absorption off.
- Asset references are checked when the project loads: `AudioEmitter.clip` must
  be an `audio` asset, `AcousticGeometry.mesh` and `AcousticVolume.mesh` `mesh`
  assets, and `geometry.asset` an `acoustics` asset (a baked world document).

### AcousticEnvironment

| Field | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` | Master switch. A disabled environment reports state `disabled`. |
| `backend` | `auto` | Requested tier: `auto`, `cpu`, `gpu_compute`, `gpu_ray_query`. A request is not a claim (see below). |
| `renderer` | `binaural` | `binaural` (dataset-free Brown-Duda structural head model, for headphones) or `stereo` (equal-power panning). |
| `reverb` / `reverb_source` | `parametric` / `traced` | Late reverb renderer (`off`, `parametric`, `convolution`) and where its parameters come from: `traced` energy, analytic `volumes`, or `off`. |
| `update_hz`, `reverb_update_hz` | 15, 4 | Occlusion/early reflection and late field update rates. |
| `speed_of_sound` | 343 | Metres per second, 300 to 400. |
| `air` | 20 C, 50 % | ISO 9613-1 absorption from `temperature_c` (-20 to 50) and `humidity_percent` at the eight exact octave midbands (63.1 Hz to 7.94 kHz), or explicit `absorption_db_per_m` (8 bands, or 4 mapped by the rule above; wins), or `enabled: false`. The mixer and tracer use it as an amplitude coefficient in Np/m (energy decays as `exp(-2 m d)`). |
| `quality` | see schema | `occlusion_rays` 16, `reflection_order` 2 (3 is ray-guided and cheap per source), `max_reflections` 8 (up to 64; each tap costs about 2 ms per second of audio for 32 binaural voices), `er_rays` 256, `reverb_rays` 4096, `max_bounces` 64, `histogram_length_s` 2, `histogram_bin_ms` 1, `late_start_ms` 80, `receiver_radius_m` 1, `time_budget_ms` 4, `diffraction` true, `diffraction_max_detour_m` 10. With `backend: "cpu"`, `reverb_rays` is at most 65,536. |
| `seed` | 1 | Deterministic tracing seed. |
| `geometry` | meshes on | `render_meshes`, `physics_bodies` (default false), baked `asset`, `default_material`, `mask`. |
| `proxy2d` | absent | The 2D to 3D proxy (next section). |

### AcousticSource and AudioEmitter

`engine.AcousticSource` (`enabled`, `occlusion`, `reflections`, `reverb_send`,
`doppler`, `propagation_delay`, `air_absorption`, `radius_m`, `priority`, `hero`)
sets the acoustic options of every voice created for its entity through
`engine_project::audio::source`/`configure`, and of authored emitters. It wins
over native `PlayOptions.acoustics` while an enabled environment exists; without
an environment, or without the component, native options are used as given and
the legacy mixing path is untouched. `hero` voices get per-pair convolution (at
most four). When more than 256 sources are playing, the highest
`priority / distance` are submitted, and the service traces at most 64.

`engine.AudioEmitter` makes audio authorable instead of native-script-only:

- `clip` (required), `autoplay` (default true), `looped`, `bus`
  (`music`, `effects`, `dialogue`), `gain` 0 to 1, `pitch` 0.125 to 8.
- `spatial` (default present): distance model `min_distance`, `max_distance`,
  `rolloff`, `attenuation` (`none`, `linear`, `inverse`). The voice follows the
  entity transform. Omit `spatial` (set it absent) for non-positional music or UI.
- `play_on` / `stop_on`: event names that restart or stop playback, delivered
  with `engine_project::audio::notify` (2D triggers notify
  `trigger:<entity>:<enter|stay|exit>` automatically).
- Emitters are created when the scene starts or loads, and need a host that
  called `Runtime::set_audio`; headless runs without audio skip them.

`engine.AudioListener` makes the entity's world position and rotation (forward
`-Z`, up `+Y`) the listener, following it every tick. The first active listener
in authored-ID order wins, and a native `audio::listener` call overrides it.

## 3D scenes and acoustic geometry

3D `engine.PhysicsBody3D` contact transitions can drive an authored emitter:
set `play_on: "physics.contact.start"` and/or
`stop_on: "physics.contact.stop"`. The accepted, bounded contact event targets
each body separately. Audio observes it in the physics frame after attachment
positions update; script and event-binding callbacks still receive it on the
next tick. This works for all 3D collider shapes and needs a configured audio
host.

Set `AcousticEnvironment.geometry.physics_bodies: true` to include collider-only,
non-sensor 3D **box** bodies in the acoustic world. Fixed boxes are static;
dynamic and kinematic boxes update as dynamic instances. Their authored
`AcousticMaterial` controls sound, independently of the physics material.
`AcousticGeometry.mask` (or the environment mask) applies. Explicit
`AcousticGeometry.mesh` and enabled `MeshRenderer` geometry take precedence
over the collider, and `AcousticGeometry.mode: "exclude"` removes it. Other
3D collider shapes currently produce a named warning and no acoustic proxy.
The opt-in defaults off, so existing scenes retain their geometry behavior.
Collider boxes contribute to acoustic bakes when meshes are included.

Every entity with a `MeshRenderer` and a world transform contributes its mesh
as an instance (`static` unless `AcousticGeometry.mode` says otherwise). Tips:

- Use `AcousticGeometry.mesh` to substitute a low-polygon acoustic mesh for dense
  render meshes (limits: 262,144 triangles per mesh, 524,288 static, 65,536
  dynamic, 16,384 instances, 1,024 dynamic).
- Skinned or deformed geometry uses its base mesh in v1.
- Degenerate triangles are dropped and counted in the world statistics.
- Static changes (moving a static mesh, adding or removing geometry) trigger a
  debounced rebuild at most every 0.5 s and the `acoustics.world_rebuilt` event.
  Dynamic instances only update their transform every tick.
- `room` volumes are treated as axis-aligned boxes for the analytic
  `reverb_source: "volumes"` (rotation is ignored): the room that contains the
  listener supplies Eyring RT60 per band, its open faces count as perfect
  absorbers, and the late level is the diffuse field relative to the direct
  sound at 1 m. With `volumes` and no room around the listener the late field
  is off. Tracing still runs; lower `quality` if that cost matters.

## 2D games: the proxy world

`engine.AcousticEnvironment.proxy2d` synthesizes a 3D world in the background so
2D games get the same propagation. Footprints are non-trigger `Collider2D`,
non-sensor `engine.PhysicsBody2D` (box, ball, capsule, with the transform's
rotation; `convex_hull` as its polygon, `trimesh` as one polygon per triangle, `compound` as
its box, ball, capsule and hull parts; `cylinder`, `heightfield` and unsupported parts add a
warning naming the entity and shape; the 2D schema does not author `cylinder`) and `engine.AcousticVolume` with `space: "proxy2d"` (a static solid
box). The proxy builder accepts polygons of at most 32 vertices and at most 8192 footprints in
all: a `convex_hull` with more vertices is simplified to 32 (dropping the corners that cut the
least area; the result stays convex) and a `trimesh` or scene beyond 8192 footprints keeps the
first 8192, each with a warning naming the entity (`simplified from N to 32 vertices`,
`trimesh footprints capped at 8192`, `proxy2d footprints beyond the limit`); the build never
fails for them. Their `AcousticMaterial` applies, otherwise `proxy2d.material`. While a
proxy is active 3D meshes and world-space volumes are ignored (the build lists
them as warnings), and all propagation runs in proxy space.

Choose the proportions with **`units_per_meter`**, the number of world units in
one acoustic metre (0.001 to 1000). Set it so a character maps to about 1.8 m:
a 16-unit-tall character is `units_per_meter: 9`, a 2-unit-tall one `1.1`.
Level geometry scales with it, so halving `units_per_meter` doubles the room's
width and height. `depth_m` and `wall_height_m` are in metres and do not follow it:
the reverb time doubles only if you double the depth too (an 8 m deep room at
`units_per_meter: 1` becomes 16 m at 0.5). Sources and the listener are
mapped automatically, and voices get `metres_per_unit = 1 / units_per_meter`.

- `plane: "side_view"` (platformers): 2D `(x, y)` becomes acoustic `(x, y)`, each
  footprint is extruded over `depth_m` along z, and `enclose_depth` closes the
  slice with front and back planes (`side_material`). Sources and the listener
  sit at `z = 0`.
- `plane: "top_down"`: `(x, y)` becomes `(x, height, -y)`; footprints are extruded
  to `wall_height_m`, with a `floor` and a `ceiling` (unless `open_sky`), and
  sources and the listener at `ear_height_m`. 2D up (`+y`) is acoustic forward.
- `enclosure`: `none`, `auto` (level bounds plus `margin_m`) or `bounds` with
  `bounds: [min_x, min_y, max_x, max_y]`. `open_sky: true` removes the top face
  so rays escape and the reverb tail falls. `floor_material`, `ceiling_material`
  and `side_material` cover the synthesized surfaces.
- Moving 2D bodies rebuild the proxy (debounced to 0.5 s), because the
  synthesizer does not expose per-footprint handles. Prefer static colliders for
  rooms and let dynamic bodies be small.
- A tilemap component does not exist yet; the synthesizer works on generic
  footprints, so a future tilemap only needs to emit them.

## Backends, tiers and fallback

`backend` requests a tier; the status reports the truth.

| Tier | `active` | Hardware RT | Needs |
| --- | --- | --- | --- |
| 1 | `gpu_ray_query` | yes | Vulkan adapter with wgpu's experimental ray query, passing the self-test (verified only on one RTX 5080 / Windows / wgpu 30.0.1) |
| 2 | `gpu_compute` | no (GPU-accelerated BVH traversal) | Any wgpu adapter with compute, passing the self-test |
| 3 | `cpu` | no | Always available |

`auto` tries 1, 2, 3; an explicit preference tries that tier and then the lower
ones. GPU tiers exist only when the host supplies them
(`Runtime::set_acoustics`); the engine-project crate does not depend on wgpu.
Linux Vulkan and macOS ray query are unverified, DirectX 12 does not expose it
here. A scene with an environment and no host configuration gets a CPU-only
synchronous service, so headless runs and tests work without a GPU.

`engine-desktop` is the host that supplies the GPU tiers. Before the scene starts
it calls `Runtime::set_acoustics` with `engine_acoustics_gpu::gpu_backends()` (ray
query, then compute; the service appends the CPU tier), so `auto` follows the order
above. Visible runs use the threaded service; `--headless` and `--screenshot` runs
use the synchronous, bitwise-repeatable one. The tiers open their own wgpu devices
when the service first selects them, independent of the renderer, so the renderer
and the tracer coexist on one GPU (see the measurement below). A host that already
called `set_acoustics` keeps its own configuration.

### Choosing a tier: `--acoustics-backend`

```text
engine run <manifest> [--headless] --acoustics-backend auto|ray_query|compute|cpu
```

The option replaces the authored `AcousticEnvironment.backend` for the run (it sets
`AcousticControl.override_backend`). `ray_query` and `compute` request that GPU tier
and fall back below it; `cpu` never creates a GPU instance. Native hosts use
`RunOptions.acoustics_backend` or call
`engine_desktop::configure_acoustics(runtime, headless, backend)`. The report's
`scene.acoustics` (and the `acoustics` object of `project_run_headless` and
`render_screenshot`) says what actually ran:

```jsonc
{"requested":"Auto","active":"GpuRayQuery","state":"Active","hardware_rt":true,
 "adapter":"<adapter name>","fallback_reason":null}
``` In a
headless run without `set_audio` a private offline mixer hosts the parameter
publisher: the status, events and hooks work, nothing is audible.

`status.state` is `disabled`, `starting`, `active` (the requested tier runs and
produced a validated result), `fallback` (a lower tier runs; `fallback_reason`
says why, at most 512 bytes) or `failed` (no tier works, for example an invalid
world; the mixer is dry and the coded reason is reported). There is no automatic
promotion: set `AcousticControl.retry_gpu` or reload the scene to re-probe.

## Events and status

Delivered through the existing `EventBindings` and `register_event_handler`,
at most 32 per tick (extras are dropped and noted in the runtime log):

| Event | Payload |
| --- | --- |
| `acoustics.backend_changed` | `{from, to, reason}` (`cpu`, `gpu_compute`, `gpu_ray_query`) |
| `acoustics.occlusion_changed` | `{source, occluded, visible_fraction}`; the event source is the emitter entity. Hysteresis: occluded below 0.3 visible, clear above 0.7, once per crossing. |
| `acoustics.world_rebuilt` | `{revision, triangles, dropped_degenerate}` |
| `acoustics.failed` | `{code, message}`, once per distinct failure |

`RuntimeSnapshot.acoustics` (`Runtime::acoustics_status`) carries the status:
requested and active backend, state, fallback reason, adapter, hardware RT flag,
world statistics, update counters and timings, budget overruns, publisher
statistics, the mixer counters (`mixer`: acoustic voices, voices that fell back to
the legacy path at the cap, adopted frames, rejected kernels, hero voices, reverb
ringing) and at most 32 per-source entries. It is absent without an environment.

## Native hooks and MCP

Native game code can:

- read and write the `AcousticControl` resource: `override_backend`, `retry_gpu`,
  `paused`, `rebuild_world`; `status` is written by the runtime (read-only).
- register a **custom propagation backend** or GPU tiers:
  `Runtime::set_acoustics(backends: Vec<Box<dyn PropagationBackend>>, mode)` after
  `set_audio` and before the first tick. The CPU backend is always appended.
- install a **parameter hook** with `Runtime::set_param_hook` /
  `engine_project::acoustics::set_param_hook(world, hook)`. It runs on the
  propagation worker after every result and may modify the `AcousticFrame`
  before it is published (it must not block).
- install a **per-bus DSP effect** with
  `engine_project::acoustics::set_bus_effect(world, bus, effect)`; the previous
  effect is returned so the audio thread never drops it. `process` runs on the
  audio thread: it must not block or allocate.
- handle the events above with `register_event_handler`.

MCP: all components are editable with `component_set` and described by
`component_schema`; out-of-range and inconsistent values are rejected with
coded errors. Three tools work on the acoustic world without running game code
(arguments in [MCP](mcp.md)):

- `acoustics_inspect` (read): world statistics and bounds, materials, `room`
  volumes with Sabine and Eyring RT60, the proxy summary, up to 256 contributing
  entities and findings such as ignored components or a closed room that leaks.
- `acoustics_query` (read): for up to 16 point sources and a listener, the visible
  fraction, direct gain per band in dB, distance, up to 64 early reflections and the
  reverb (RT60 per band, level, mean free path, escaped fraction), always on the CPU
  tier and deterministic. Positions are scene units; a 2D proxy maps them.
- `acoustics_bake` (write, `--allow-write`): writes the scene's acoustic source
  geometry as a new sealed `AcousticWorldDocument` JSON file (never overwriting) and
  returns the `acoustics` asset entry to add to `project.json`. Loading a project
  replays every `acoustics` asset through the world builder under the default
  limits, so a hand-edited or oversized document is rejected with its `acoustics.*`
  code. The runtime still builds its world from live geometry: `geometry.asset` is
  validated but not yet used to replace it.

`project_run_headless` and `render_screenshot` return the status above as
`acoustics` (bounded to 64 KiB, with a `telemetry_omitted` entry if oversized).
The same logic is available to native code as
`engine_project::acoustics::{inspect_scene, query_scene, bake_scene}`.

## Diffraction

With `quality.diffraction` (default on) the direct sound bends around edges:
behind a pillar or around a door frame the low bands stay audible while the high
bands fall away, and walking out of a shadow is smooth (the gain is continuous
at the line-of-sight boundary, about -6 dB in every band at grazing incidence).
Edges are found automatically when the world is built: free edges of
single-sided panels, and creases whose faces meet at an angle of 165 degrees or
less (room corners seen from inside are ignored). A path may bend around up to
two edges, so both sides of a pillar work. `diffraction_max_detour_m` (0.1 to
100, default 10) bounds how far around an edge sound is followed; edges fade out
smoothly as their detour approaches it. The edge model is blended with the
volumetric occlusion by the visible fraction of the source sphere (the
source's `radius_m`), so without any usable edge the volumetric soft shadow and
transmission described above apply unchanged. Near an edge the visible
fraction is not counted from the occlusion rays (which change one ray at a
time) but computed from the geometry: the share of the source sphere on the
lit side of the plane through the listener and the edge. It therefore changes
continuously as that plane sweeps across the source, and with the default
radius of 0.25 m walking past a screen or a square pillar changes the gain by
well under 0.1 dB per millimetre. A point source (`radius_m` 0) switches at
the line of sight, smoothed only by the edge model. Round pillars (facets
turning by less than 15 degrees) keep the soft volumetric shadow; when one is
short, its top rim still lets the low bands over. Each path evaluates its 8 nearest edges (4 per leg of
a two-edge path); an edge leaving that set fades out rather than dropping.

## Measured listener sweep

`crates/engine-acoustics/tests/sweep.rs` checks propagation and mixing end to
end. A static source stands 1.5 m above a rigid floor (absorption 0 in every
band) and the listener, also at 1.5 m, moves from 2 m to 8 m away in 16 steps.
The run uses the CPU backend with a fixed seed, `reflection_order` 1, no
diffraction, no air absorption, reverb off and a `StereoPan` voice with no
distance law (`Attenuation::None`), so the floor reflection is the only tap and
the output is a two-path comb filter. The probe is 4096 samples of periodic
noise with unit magnitude in every bin, so after 4 settle blocks each 4096-sample
window gives the exact transfer function `H = Y / X` per 11.7 Hz bin.

The prediction uses only what the service publishes: `dt` is the tap's
`delay_s`, which matches the image-source geometry within 0.1 ms. The notches
fall at `(2k + 1) / (2 dt)`, and the depth is `20 log10((1 + r) / (1 - r))`
with `r` the tap's 1 kHz gain divided by the direct gain. The published direct
gain carries no spreading (the mixer's distance law adds it), while the tap
carries `1 / L` for its path length `L`. With `Attenuation::None`, `r` is
therefore `1 / L`, about 0.28 at 2 m and 0.12 at 8 m. Under the default inverse
law the mixed ratio would be `d / L`. The test asserts that every predicted
notch below 4 kHz with `k <= 2` has a `|H|` minimum within 2 bins, at least
`depth - 3 dB` below the mean of the neighbouring peaks at `k / dt` and
`(k + 1) / dt` and within 1 dB of `depth` either way, and that the `k = 0`
notch rises with distance. Measured
frequencies are parabolic-interpolated minima (Rust 1.99.1, 48 kHz, 512-frame
blocks):

| Distance (m) | dt (ms) | k | Predicted notch (Hz) | Measured notch (Hz) | Expected depth (dB) | Measured depth (dB) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2.0 | 4.681 | 0 | 106.8 | 106.8 | 4.95 | 4.90 |
| 2.0 | 4.681 | 1 | 320.5 | 320.4 | 4.95 | 4.90 |
| 2.0 | 4.681 | 2 | 534.1 | 534.1 | 4.95 | 4.88 |
| 2.4 | 4.204 | 0 | 118.9 | 118.9 | 4.63 | 4.59 |
| 2.4 | 4.204 | 1 | 356.8 | 356.8 | 4.63 | 4.58 |
| 2.4 | 4.204 | 2 | 594.7 | 594.8 | 4.63 | 4.61 |
| 2.8 | 3.801 | 0 | 131.6 | 131.6 | 4.32 | 4.28 |
| 2.8 | 3.801 | 1 | 394.7 | 394.7 | 4.32 | 4.30 |
| 2.8 | 3.801 | 2 | 657.8 | 657.7 | 4.32 | 4.31 |
| 3.2 | 3.459 | 0 | 144.6 | 144.5 | 4.03 | 3.99 |
| 3.2 | 3.459 | 1 | 433.7 | 433.7 | 4.03 | 4.03 |
| 3.2 | 3.459 | 2 | 722.8 | 722.8 | 4.03 | 4.01 |
| 3.6 | 3.167 | 0 | 157.9 | 157.8 | 3.76 | 3.73 |
| 3.6 | 3.167 | 1 | 473.7 | 473.7 | 3.76 | 3.75 |
| 3.6 | 3.167 | 2 | 789.5 | 789.5 | 3.76 | 3.75 |
| 4.0 | 2.915 | 0 | 171.5 | 171.7 | 3.52 | 3.50 |
| 4.0 | 2.915 | 1 | 514.5 | 514.5 | 3.52 | 3.52 |
| 4.0 | 2.915 | 2 | 857.5 | 857.5 | 3.52 | 3.51 |
| 4.4 | 2.698 | 0 | 185.3 | 185.2 | 3.30 | 3.28 |
| 4.4 | 2.698 | 1 | 556.0 | 555.9 | 3.30 | 3.29 |
| 4.4 | 2.698 | 2 | 926.6 | 926.6 | 3.30 | 3.30 |
| 4.8 | 2.508 | 0 | 199.3 | 199.3 | 3.10 | 3.09 |
| 4.8 | 2.508 | 1 | 598.0 | 598.0 | 3.10 | 3.10 |
| 4.8 | 2.508 | 2 | 996.6 | 996.6 | 3.10 | 3.10 |
| 5.2 | 2.342 | 0 | 213.5 | 213.4 | 2.92 | 2.91 |
| 5.2 | 2.342 | 1 | 640.5 | 640.5 | 2.92 | 2.91 |
| 5.2 | 2.342 | 2 | 1067.4 | 1067.4 | 2.92 | 2.92 |
| 5.6 | 2.195 | 0 | 227.8 | 227.9 | 2.76 | 2.74 |
| 5.6 | 2.195 | 1 | 683.3 | 683.3 | 2.76 | 2.75 |
| 5.6 | 2.195 | 2 | 1138.9 | 1138.8 | 2.76 | 2.75 |
| 6.0 | 2.065 | 0 | 242.2 | 242.0 | 2.61 | 2.60 |
| 6.0 | 2.065 | 1 | 726.5 | 726.5 | 2.61 | 2.61 |
| 6.0 | 2.065 | 2 | 1210.8 | 1210.8 | 2.61 | 2.60 |
| 6.4 | 1.948 | 0 | 256.6 | 256.7 | 2.47 | 2.47 |
| 6.4 | 1.948 | 1 | 769.9 | 769.9 | 2.47 | 2.47 |
| 6.4 | 1.948 | 2 | 1283.2 | 1283.2 | 2.47 | 2.46 |
| 6.8 | 1.844 | 0 | 271.2 | 271.3 | 2.35 | 2.35 |
| 6.8 | 1.844 | 1 | 813.6 | 813.6 | 2.35 | 2.35 |
| 6.8 | 1.844 | 2 | 1356.0 | 1356.1 | 2.35 | 2.35 |
| 7.2 | 1.749 | 0 | 285.8 | 285.5 | 2.24 | 2.23 |
| 7.2 | 1.749 | 1 | 857.5 | 857.4 | 2.24 | 2.23 |
| 7.2 | 1.749 | 2 | 1429.2 | 1429.1 | 2.24 | 2.23 |
| 7.6 | 1.664 | 0 | 300.5 | 300.7 | 2.14 | 2.13 |
| 7.6 | 1.664 | 1 | 901.6 | 901.5 | 2.14 | 2.13 |
| 7.6 | 1.664 | 2 | 1502.6 | 1502.6 | 2.14 | 2.13 |
| 8.0 | 1.586 | 0 | 315.3 | 315.3 | 2.04 | 2.04 |
| 8.0 | 1.586 | 1 | 945.8 | 945.7 | 2.04 | 2.04 |
| 8.0 | 1.586 | 2 | 1576.3 | 1576.2 | 2.04 | 2.03 |

Every notch is within 0.3 Hz of the prediction and every depth within 0.1 dB of
the expected value. The click test plays a looped 250 Hz sine while the
listener glides from 2 m to 8 m over 64 blocks, with one propagation update per
block. The largest absolute second difference of that render is 1.42 times that
of a render that holds the listener at 2 m. The limit is 2.

## Limitations

- Edge diffraction is first and second order (around at most two edges) on
  the direct path only, with a thin-screen (knife-edge) loss that ignores the
  wedge angle; reflections do not diffract. Smooth curved occluders whose
  facets meet at less than 15 degrees have no edges and keep the soft
  volumetric shadow. A path that would need a third edge (for example over the
  flat top of a short round pillar) can step slightly, by up to about 0.04 in
  energy in the lowest band.
- The binaural model is analytic and not individualized: front/back confusion is
  likely and elevation cues are weak. No HRTF datasets are shipped.
- One listener-centric late field serves all sources; only up to four `hero`
  sources get a per-pair reverb.
- Skinned and deforming geometry is not modelled; moving 2D footprints rebuild
  the proxy with a 0.5 s debounce.
- A single mixer-wide `update_hz`/`reverb_update_hz`, backend list and service
  mode are fixed when the service is created and persist across scene changes;
  quality, seed, air and geometry settings follow the current scene. A scene
  without an environment stops the service.
- The mixer's control mutex is still blocking (existing behaviour); the audio
  callback never waits on propagation.
- Linux Vulkan and macOS hardware ray queries are unverified; DirectX 12 and
  Metal are not supported for hardware ray queries.
- Closed solids apply their transmission twice (once per crossed surface), so use
  single panels or author the square root of the intended transmission for thick
  walls. A closed box leaks about 1e-5 of rays through its edges.
- At the default quality (4,096 rays by 64 bounces) the CPU tier does not fit its
  4 ms budget on a few threads; the threaded service halves the ray count until it
  does, so late reverb is noisier on slow CPUs.
- Not goals: parity with commercial middleware, wave-based simulation, measured
  HRTFs, ambisonics, head tracking, deforming acoustics.
