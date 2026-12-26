# Baking lightmaps

A lightmap stores the indirect light of objects that never move: light that has bounced off walls
and floors, and light of the sky with its shadowing. `engine project lightmaps` computes the maps
offline on the CPU, without a GPU, and writes them into the project. The game then only reads a
texture. This page is for game authors. How the renderer uses the maps is in
[Indirect lighting](rendering-indirect.md#supplied-lightmaps-uv2), and why the baker works as it does
is in the [decision record](decisions/lightmap-baker.md).

## Quick start

1. Give every mesh that should hold baked light a second UV set ([below](#the-second-uv-set)).
2. Add a `LightmapStatic` component to these meshes, and to the lights that never change.
3. Make sure that the scene has a `Camera3D`: its exposure is part of the maps.
4. Close the scene in the editor, or save it, and run a quick bake:

   ```text
   engine project lightmaps path/to/project.json --preset draft
   ```

5. Reload the scene in the editor and look at it. Then bake with the default quality:

   ```text
   engine project lightmaps path/to/project.json
   ```

`engine` stands for the command in [Project commands](commands.md#running-the-tool). Bake with a release build
of the tool (`cargo run --release -p engine-tooling --bin engine -- ...`).

## Mark objects and lights

Only entities with a `LightmapStatic` component take part. Everything else is ignored by the bake,
so a door that opens leaves no baked shadow.

```json
{"id": "floor", "name": "Floor", "components": {
  "Transform": {"position": [0, 0, 0]},
  "MeshRenderer": {"mesh": "floor"},
  "LightmapStatic": {"density": 2.0}
}}
```

All fields are optional:

| Field | Default | Meaning |
| --- | --- | --- |
| `density` | 1 | Multiplies the texels per metre of this mesh, 0.01 to 100. Raise it for a floor with fine shadows, lower it for a distant wall. |
| `receive` | true | `false` gives the mesh no map of its own; it still blocks and reflects light for the others. |
| `side` | `front` | The side that is baked. `back` is for a room built as one mesh whose normals point outwards. |
| `bake` | `indirect` | On lights, `all` also bakes direct diffuse illumination. |

On a light without a mesh, leave `density`, `receive` and `side` at their defaults.
Set `"LightmapStatic": {"bake": "all"}` on a fixed light to bake its direct light and shadows
onto static receivers. Publishing writes `baked_lights` in the scene with the target asset and the
enabled light components it baked. When that asset supplies the camera's maps, the renderer omits
those lights from the frame. `--clear` removes the record and restores live lighting. Rebake after
changing a light or its mode.

**Dynamic objects receive no light from a fully baked light.** It also loses live highlights and
moving shadows. Keep `indirect` for lights that must illuminate characters or drive the live sky.

The bake refuses a mesh or light that can move or change its shape, and says why
(`lightmap.static.invalid`): one with a dynamic or kinematic body, a character controller, a skin,
morph targets or a streamed texture, one that an animation, sequence, ragdoll or vehicle moves, and
one below an ancestor that moves. It cannot see motion by scripts or native code, so do not mark
such objects.

Meshes with a custom shader and meshes with `"receive": false` block and reflect light but hold no
map. Transparent meshes take no part.

## The second UV set

A map needs a place for every part of a surface, so each mesh that receives light needs `uv2`: a
second UV set in which nothing overlaps. In a glTF file this is `TEXCOORD_1`; most modelling tools
call it a lightmap UV or can unwrap it automatically.

- All coordinates lie in 0..1, and no two parts of the surface share a place.
- Leave some room between the charts: at least 2 texels at the density that you bake with.
- Every level of `MeshLods` needs the same layout as level 0.

A mesh without one can get a copy that has it ([below](#generate-a-second-uv-set)). Without a second UV set the bake stops with `lightmap.uv2.missing` and lists
the meshes; a bad one gives `lightmap.uv2.invalid`. Instances of one mesh can share it, because each
gets its own place in the maps.

### Generate a second UV set

```text
engine project unwrap-uv2 path/to/project.json floor --output-id floor-uv2
```

copies the mesh asset `floor` into the new mesh asset `floor-uv2` and gives the copy a second UV set. Then name
`floor-uv2` in the `MeshRenderer` of the static objects. The command never changes `floor`, a scene or an
existing asset. The new file lies beside that of the source.

- The copy keeps the triangles in their order, and the position, normal, UV and colour of every vertex. It has more
  vertices, because those on the rim of a chart are doubled. A second UV set of the source is replaced in the copy.
- The charts lie 4 texels apart at 8 texels per metre, the density of `--preset final`, for a mesh that is
  drawn at its own size. At a much lower density, also with `--preset draft`, the bake can warn that charts are
  too close (`lightmap.warning.uv2_gap`).
- The copy does not follow the source. After a change of the source, run the command again with another output ID, or
  remove the old copy and its entry in `project.json` first.
- Do not use it for the levels of a `MeshLods`: each level would get a layout of its own.
- A mesh asset holds no skin and no morph targets; those belong to an entity and its model. Do not use the
  copy on such an entity. It could not be baked anyway.

Two runs with the same mesh and output ID give the same file. The result is checked in the same way as before a bake,
and nothing is written if it fails:

| Code | Reason | What to do |
| --- | --- | --- |
| `lightmap.unwrap.exists` | The output ID exists, or the file for it does: it belongs to an asset with another ID, which the message names, or no asset lists it and it has other content. | Choose another ID. Or remove the asset that owns the file and the file, or move the unlisted file away. |
| `lightmap.unwrap.id` | The output ID is empty, too long, starts with `@` or has control characters. | Choose another ID. |
| `lightmap.unwrap.limit` | Over 200,000 triangles, over 4096 triangles around one point, or a new file over 64 MiB. | Split the mesh, or unwrap it in the modelling tool. |
| `lightmap.unwrap.degenerate` | Triangles are too thin for a place of their own, and no larger one touches them. The message says how many. | Merge their vertices, or delete them. |
| `lightmap.unwrap.unsupported` | The mesh file has fields that the engine does not know, which the copy would lose. | Remove the fields. |
| `lightmap.unwrap.failed` | No valid layout was found. | Unwrap the mesh in the modelling tool. |

Thin triangles that touch a larger one take the light of the point where they touch it; the output counts them
in `flat_triangles`. An ordinary mesh of 100,000 triangles takes some seconds in a release build. Meshes with many long,
thin triangles take longer. The command shows no progress. Ctrl-C ends it; if that happens in the moment in
which it writes, a mesh file that `project.json` does not list can stay, and the same command run again uses it. Only the command
line has this function, not the editor or MCP.

## Run a bake

```text
engine project lightmaps <manifest> [--scene S] [--camera C] [--preset draft|final] [--density N] [--samples N] [--bounces N] [--sky baked|realtime] [--threads N] [--check | --clear] [--force] [--replace-supplied]
```

| Option | Default | Meaning |
| --- | --- | --- |
| `--scene S` | the startup scene | Project-relative path of the scene. Each scene is baked on its own. |
| `--camera C` | the first active camera by ID | Entity ID of the `Camera3D` whose exposure, ambient light and atmosphere the maps use. |
| `--preset` | `final` | `draft`: 2 texels per metre, 64 samples, 2 bounces. `final`: 8, 256, 4. Both remove noise ([below](#noise)). |
| `--density N` | from the preset | Texels per metre, 0.01 to 256. |
| `--samples N` | from the preset | Paths per texel, an even number from 2 to 16384. More samples give less noise. |
| `--bounces N` | from the preset | Diffuse reflections, 1 to 16. |
| `--sky` | `baked` | `realtime` leaves the sky out of the maps, for a sky that changes. |
| `--threads N` | all hardware threads, at most 256 | Does not change the result. |
| `--check` | | Only reports the state. |
| `--clear` | | Removes the bake. |
| `--force` | | Bakes even when the maps are up to date. |
| `--replace-supplied` | | Allows the bake to replace maps that another tool made. |

Progress and warnings go to stderr. Stdout gets one JSON line with the state, the maps, a noise
estimate, the cameras that were changed and the warnings. The exit status is 0 on success, 1 when the
project or the bake has a problem, 2 for wrong arguments and 3 for an internal error of the baker.

A bake writes:

- the maps and a record, `bake.json`, in `assets/lightmaps/<scene>/`. A map of 1024 x 1024 texels takes 4 MiB
  ([RGB9E5](rendering-indirect.md#lightmap-formats)), in the file, in memory and on the graphics card, so 31 of them
  fit in the 128 MiB of a project. Earlier versions wrote RGB32F maps of 12 MiB, of which ten fit. Those still work, and a new bake replaces them; if the state is `fresh`, use `--force`;
- the `lightmaps` list of the `indirect` asset that the cameras name. If none names one, the bake
  creates an asset and adds it to `project.json`;
- the scene: a `MeshLightmap` on every receiver, and the asset on every `Camera3D` without one.

It writes these files only after the bake has ended. An error or Ctrl-C while it bakes leaves the project as it
was, apart from the empty file `.lightmap-bake.lock`, which keeps two bakes apart and can stay out
of version control. If the process is killed in the short time in which it writes, run the bake
again to repair the project.

The editor can bake too: see [Lightmaps in the editor](portable-editor.md#lightmaps). It reads the
scene again by itself.

**An open editor does not notice a bake from the command line at once.** Its next check of the lightmaps finds it and
reads the project again, and saving then works as usual. If there are unsaved changes or the game runs, the check only
shows a warning. A save that comes before the project was read again writes nothing and asks which version stays
([Files changed by another program](portable-editor.md#files-changed-by-another-program)). If you keep the version of
the editor, the bake is undone in part, and the state becomes `incomplete`.

Agents can do the same over [MCP](mcp.md): `lightmap_inspect` reads the state, and `lightmap_bake`, which needs
`--allow-write`, bakes.

### Noise

Each texel is computed from random paths, so its light is slightly wrong, and neighbours are wrong by
different amounts. A bake therefore ends with a denoiser that smooths these differences within each
surface. It stops at creases, at the borders of charts and at
walls, also when the floor goes around the wall through a door, and it keeps the total amount of light. Where
a thin wall stands on a floor of one piece, only the light shows the wall: a dark strip narrower than 3 texels
can then get some light from beside it. The denoiser cannot tell a very faint shadow from noise, so
if a soft contact shadow looks washed out or some mottling is left, use more `--samples`. The noise estimate in
the output is the one before the denoiser.

## Read the state

```text
engine project lightmaps path/to/project.json --check
```

exits with 0 only if the state is `fresh`, so it fits in a build script. It writes nothing.

| State | Meaning | What to do |
| --- | --- | --- |
| `missing` | The scene was never baked. | Bake. |
| `fresh` | The maps belong to the scene as it is. | Nothing. |
| `stale` | A static object, a static light, the sky or atmosphere, the exposure or a setting changed. | Bake again. The game still runs, with the old light. |
| `incomplete` | Files are missing or were changed, or a bake was interrupted. | Bake again. |
| `supplied` | The maps come from another tool. | Nothing, or bake with `--replace-supplied`. |

Settings are part of the state. Give `--check` the same `--camera`, `--preset`, `--density`, `--samples`,
`--bounces` and `--sky` as the bake, or it reports `stale`.

`engine project package` warns about each scene that has marked objects or a bake and is not `fresh`.
It compares with the default settings, so it also warns about a bake with others; then
use `--check` with your settings. The warning does not stop the package.

## What is baked and what stays live

| Light | In the maps | Live |
| --- | --- | --- |
| Static light, direct (default) | no | yes, with shadows and highlights |
| Fully baked light, direct | diffuse | no |
| Static light, after one or more bounces | yes | no |
| Sky: the global environment of the `indirect` asset, or without one the camera's `ambient` and the sky of its `atmosphere` | yes, unless `--sky realtime` | highlights only |
| Unlit static meshes, as light sources | yes | they show their own colour |
| Lights without `LightmapStatic` | no | direct light only |

By default a static light can still cast the shadow of a moving character. Moving that light makes
only the bounced part wrong until the next bake. Objects without a map keep using probes and ambient
light. Normal maps do not change the baked part.

Screen-space ambient occlusion still darkens baked light. Screen-space or ray-traced GI replaces it
where it runs.

## Accuracy

The GPU test `rough_floor_matches_live_direct_light` in
`crates/engine-tooling/tests/gpu_lightmap_atmosphere.rs` compares the mean linear HDR colour
of a rough floor before and after baking a single overhead light. Each channel must agree within 5%.

`crates/engine-tooling/tests/gpu_lightmap_bake.rs` bakes three small scenes, draws them with the
renderer and compares the pixels, before tone mapping, with the reference path tracer of
`engine-render-rt`: a closed room lit by an unlit plate, the same room lit by the sky through a hole in
its ceiling, and two panels of very different brightness that lie side by side in one map.

```text
cargo test -p engine-tooling --test gpu_lightmap_bake -- --ignored --test-threads=1 --nocapture
```

It needs a Vulkan graphics card with ray queries, and fails on any other. The targets are a mean
absolute relative error of at most 5%, and at most 10% error in 95% of the pixels that are not on an
edge. The test also makes faults on purpose (one bounce more or less, a factor of pi, flipped maps)
and fails if the comparison does not find them.

The table holds only measured values, from the lines of the test output that start with `MEASURED`.

| Scene | Mean error | Pixels within 10% | Adapter | Date |
| --- | --- | --- | --- | --- |
| Emitter room | 1.68% | 99.97% | NVIDIA GeForce RTX 5080 (Vulkan) | 2026-12-23 |
| Sky room | 2.25% | 99.91% | NVIDIA GeForce RTX 5080 (Vulkan) | 2026-12-23 |
| Neighbours, bright panel | 1.66% | 100.00% | NVIDIA GeForce RTX 5080 (Vulkan) | 2026-12-23 |
| Neighbours, dark panel | 1.66% | 100.00% | NVIDIA GeForce RTX 5080 (Vulkan) | 2026-12-23 |

The path tracer has no point, spot, area or directional lights. The tests in
`crates/engine-lightmap/tests/`, which need no graphics card, cover their bounced light.

A surface also reflects a small part of the light as highlights instead of diffusely: 4% for a
non-metal at roughness 1. The renderer takes that part off when it draws the map, but the bounces
inside the map leave it out, as the path tracer does.

## Scenes with an atmosphere

A camera with an [`atmosphere`](rendering-atmosphere.md) bakes like any other. The maps hold the light of its sky with
the shadowing of the static meshes, so a room gets sky light only through its windows. They also hold the bounced
light of the static suns, reddened by the air as in the game. Nothing needs to be set for this.

- **The suns** are the first four enabled `DirectionalLight`s by entity ID, as in the game. All of them light the
  baked sky, including suns without `LightmapStatic`. Marking a sun bakes its bounced light.
  With `"bake": "all"` the baker also samples the sun at each receiver. The runtime then leaves
  that sun out of frames using the published maps, so it no longer lights the live atmosphere.
- **A sun that moves in the game** (a day and night cycle) leaves the maps with the sky of the scene file. Bake with
  `--sky realtime`, and do not mark the sun. Then the sky stays live, but nothing in the scene shades it.
- **The altitude** is that of the camera in the scene file. It matters over hundreds of metres, not over a few. A
  change of the camera's height makes the bake stale; other moves of the camera do not.
- **Several cameras** should have the same atmosphere. The bake uses that of one camera and warns about each
  camera with other settings or another height (`lightmap.warning.atmosphere`).
- **Clouds** are absent from the maps. Their shadows dim only live direct sunlight. Baked direct
  light, bounces and sky light stay unchanged under a cloud. Fog and aerial perspective are live too.
- With a global environment in the `indirect` asset, or with `"engine.atmosphere.lighting": false` in
  `render_features`, the sky of the atmosphere does not light surfaces in the game, so it is not baked either. The suns
  are still reddened.

`crates/engine-tooling/tests/gpu_lightmap_atmosphere.rs` draws an open floor and two walls with the live sky and
with their maps, and allows a difference of 6%. It needs a graphics card. On an NVIDIA GeForce RTX 5080 (Vulkan,
2026-12-23) the maps differed by at most 1.3% on the floor, 3.9% on the wall toward the sun and 3.1% on the wall away
from it:

```text
cargo test -p engine-tooling --test gpu_lightmap_atmosphere -- --ignored --test-threads=1 --nocapture
```

## Known limits

- **Missing maps after a clone.** The maps are large, 4 MiB for 1024 x 1024 texels, so some teams keep
  them out of version control. Then the project does not load until every scene is baked again: the
  state is `incomplete`, and a plain bake restores the maps. Keep `bake.json` under version control.
- **Budget.** All `indirect` assets of a project together can hold 128 MiB, which is about 31 maps
  of 1024 x 1024. If a scene does not fit in 8 maps or in this budget, the bake stops with `lightmap.atlas.full` and names the largest
  density that fits.
- **Far from the origin.** Over 10 km from the world origin positions are rounded to 1 mm or more,
  and the bake warns. In a game with `engine.LargeWorld` the baked light can be off by that rounding.
- **Lights without shadows pass through walls**, in the maps as in the game. Shadows are off by default,
  and the bake lists such lights. Set `"shadows": {"enabled": true}` on them.
- **Exposure is baked in.** All cameras of the scene should have the same one. A change of the
  exposure needs a new bake.
- **`--sky realtime`** cannot be combined with local probes in the same `indirect` asset
  (`lightmap.sky.probes`).
- **Small, bright unlit meshes** give noise, because few paths find them. Use more samples, or a light.
- At most 4096 receivers, 4 million static triangles, 1024 static lights and 1 GiB of decoded
  textures per scene.
- Terrain, foliage, water, tilemaps and sprites hold no lightmaps.
- Bake with the game stopped.

## Remove a bake

```text
engine project lightmaps path/to/project.json --clear
```

deletes the maps and the records and restores what the scene and the asset had before the first
bake, also maps from another tool. It takes `--scene`, and works when maps are missing. Reload the
scene in an open editor afterwards. If someone has added other maps or bindings since the bake, it
stops with `lightmap.supplied`; `--replace-supplied` drops them.

To exclude one object, remove its `LightmapStatic` and bake again.
