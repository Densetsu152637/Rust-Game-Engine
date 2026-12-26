# Project and scene format, version 1

The authoring contract is JSON, parsed and validated by `engine-project`
(`Project::load`, `load_scene`, `Scene::validate`). A project directory contains a
`project.json` manifest, a startup scene, source assets and, for gameplay, an
adjacent Rust crate (see [Native game crates](scripting.md)). Generated data belongs
in a derived directory such as `.derived/`.

## Manifest

Required fields are `schema` (must be `1`), `name`, `startup_scene` and `assets`.
Optional fields are `rust`, `inputActions`, `inputBindings`, `steam` and `threading`. Unknown fields are
rejected rather than dropped.

```json
{
  "schema": 1,
  "name": "First Project",
  "rust": { "manifest": "Cargo.toml" },
  "startup_scene": "scenes/main.scene.json",
  "inputActions": { "move_right": "Right" },
  "assets": [
    { "id": "asset:player-script", "path": "src/lib.rs", "kind": "script" },
    { "id": "asset:player-mesh", "path": "assets/player.mesh", "kind": "mesh" },
    { "id": "asset:player-texture", "path": "assets/player.ppm", "kind": "texture" }
  ]
}
```

- `rust.manifest` selects the external gameplay crate's `Cargo.toml`. It defaults to
  an adjacent `Cargo.toml`; an explicit value must exist inside the project root.
- `inputActions` maps an action name to one binding token. A bare name such as
  `Right` is shorthand for the keyboard token `Key:Right`.
- `inputBindings` maps an action name to 1-16 unique physical tokens, for example
  `{"move_up": ["Key:W", "Gamepad:LeftYNegative"]}`. At most 256 actions are
  accepted. An explicit `inputBindings` entry overrides the `inputActions` entry
  for the same action. Tokens come from the shared binding registry (keyboard keys,
  mouse buttons and wheel, gamepad buttons and signed axes); see
  [Input and UI](desktop-input-ui.md).

- `steam` (optional) configures the Steam integration; see [Steam](steam.md). It is
  parsed as plain data in every build, whether or not Steam support is compiled in:
  `app_id` (required, non-zero), `cloud` (default `false`), `required` (default
  `false`) and `rich_presence` (string defaults set once Steam is ready; at most 20
  keys, keys 1-64 bytes, values up to 256 bytes, no NUL). Unknown keys inside the block
  are rejected with `project.steam.invalid`/a parse error. With `required: true` the
  game first lets Steam relaunch it when it was not started
  through Steam (optional games never do), and the
  game exits with code `4` before creating a window or GPU device when Steam is not
  available. Without the block the game never touches Steam.

  ```json
  "steam": { "app_id": 480, "required": false, "rich_presence": { "status": "Main menu" } }
  ```

- `threading` (optional) holds the thread settings. Both keys are optional, both apply when
  the runtime starts, and unknown keys are rejected.

  `affinity` is the project default for task-pool thread affinity: `"auto"` (default),
  `"all"`, `"performance"`, `"efficiency"`, `"physical"` or `{"count": n}` with `n >= 1`.
  The player's `engine.threadAffinity` setting overrides it. See [Threading](threading.md).

  `render_thread` (`true` or `false`, default `false`) presents windowed runs on a
  [render thread](rendering-architecture.md#render-thread) while the main thread already
  simulates the next redraw. Turn it on for a game whose simulation is heavy enough to
  cost frames, and measure it: the gain depends on the scene, and a press reaches the screen
  about one refresh later. Leave it off for a light simulation or when input delay matters
  most. It has not been checked on macOS hardware. The simulation itself is the same either way.

  `engine run`, packages and games started from the template honour it. Editor play always
  presents on the main thread, and headless runs and screenshots have no render thread.
  `ENGINE_PIPELINED=0` or `1` in the game's environment overrides the setting, except in
  editor play. A `render_thread` that is not `true` or `false` is a
  `project.document.malformed` error that names the line and column.

  ```json
  "threading": { "affinity": "performance", "render_thread": true }
  ```

### Assets

Each asset has a stable `id`, a project-relative `path` and a `kind`. Ids may not start with
`@`: that prefix is reserved for assets of mounted content roots (mods, installed Workshop
items), which are addressed as `@<mount>/<id>`; see
[Additional read-only content roots](asset-pipeline.md#additional-read-only-content-roots). Kinds are
`script`, `mesh`, `texture`, `font`, `font_face`, `font_config`, `audio`, `scene` and `shader`
(plus `prefab`, `model`, `animation`, `navigation`, `string_table`, `locale_config`,
`caption_track`, `indirect`, `graph` and `text_script`; see their pages). A `text_script`
asset is a `.rhai` source of at most 256 KiB (any other extension is
`project.script.language`) that the `engine.TextScript` component runs; project
validation parses it without executing it and reports `script.text.*` diagnostics, see
[Scripting](scripting.md#text-scripts-rhai). An `indirect` asset
names a bounded descriptor, binary RGB32F cube faces and optional supplied `lightmaps` in
RGB32F or [RGB9E5](rendering-indirect.md#lightmap-formats) as documented in
[Indirect lighting](rendering-indirect.md#authored-project-input). A `graph` asset is one JSON graph
document (behavior trees today) validated at project load against the kind named in
the document; see [Graph documents](ai-graphs.md).

- IDs are stable authored identifiers (non-empty, at most 256 bytes, no control
  characters). Moving or renaming a file changes only `path`; scenes keep the ID.
- Duplicate IDs and paths that collide (compared case-insensitively) are errors.
- `script` assets must name a `.rs` source and are limited to 1 MiB.
- `texture` assets are PNG (up to 8192 per axis, 128 MiB encoded) or ASCII P3 PPM
  (maximum value 255); pixels load as top-left RGBA8 with straight alpha. `mesh`
  assets are the text format `CGMESH 1` followed by `vertex x y z u v` triples
  (a non-empty triangle list of at most 1,000,000 vertices); a JSON mesh (an object
  with `vertices`, `indices` and optional `normals`) may also carry `uv2`, one finite
  pair per vertex, the second UV set that `MeshLightmap` addresses (the glTF importer
  writes it from `TEXCOORD_1` when every vertex has it). `font` assets are
  bitmap-atlas JSON referencing a separately declared texture asset; `audio`
  assets are WAV; `scene` assets are scene JSON for runtime room changes; `shader`
  assets are WGSL. `font_face` assets are TrueType/OpenType files (`.ttf`, `.otf`, `.ttc`,
  `.otc`, up to 32 MiB) and `font_config` assets configure their families and fallback
  chains (see [Text engine](text.md#font-assets)). `string_table` assets are Project Fluent
  `.ftl` files (at most 1 MiB) and the single `locale_config` asset lists which tables make up
  which locale (see [Localization](localization.md#project-integration)).
- All referenced files must exist inside the project root. Absolute paths, `..`
  traversal and symlink or junction targets outside the root are rejected.
  `Project::load` loads and validates every declared mesh, texture, font and scene.

## Scenes

The optional [`Camera3D.weather` settings](rendering-weather.md) coordinate
the sky, visibility, wind, local precipitation, lightning and thunder.

A scene has `schema` (`1`), a persistent `scene_id` and entities with unique,
persistent string IDs, names and a `components` object.

```json
{
  "schema": 1,
  "scene_id": "scene:first-project",
  "entities": [{
    "id": "entity:player",
    "name": "Player",
    "components": {
      "Transform": { "position": [0.0, 0.0, 0.0] },
      "Script": { "asset": "asset:player-script" },
      "MeshRenderer": { "mesh": "asset:player-mesh", "texture": "asset:player-texture" }
    }
  }]
}
```

Positions are finite single-precision world coordinates in metres in a
right-handed basis: +X right, +Y up, +Z toward the viewer. There is no rotation,
parent or local-transform field in version 1. A scene holds at most 65,536
entities. Every component accepts an optional `version` field that defaults to `1`;
saving writes it explicitly. Unknown component names and unsupported versions are
errors. Component references to assets must match the declared kind.

| Component | Fields |
| --- | --- |
| `Transform` | `position` `[x,y,z]` |
| `Script` | `asset` (a `script` asset ID) |
| `MeshRenderer` | `mesh` (mesh asset), optional `texture` (texture asset) |
| `MeshLods` | requires `MeshRenderer`; `meshes` (up to 7 coarser mesh asset IDs, finest first), `thresholds` (one strictly decreasing screen-height fraction in `(0,1]` per level including level zero, so `meshes.length + 1` values, default `[1]`), `hysteresis` in `[0,1)` (0.1). Selected per camera; shadows keep `MeshRenderer.mesh`. See [mesh LOD](rendering-lod.md#authored-meshlods). |
| `MeshLightmap` | requires `MeshRenderer`; `lightmap` (index 0..7 into the active `Camera3D.lighting.indirect` asset's `lightmaps`, default 0), `scale` and `offset` (atlas region, `uv2 * scale + offset`; scale in `(0,1]`, offset in `[0,1]`, `offset + scale <= 1`, defaults `[1,1]` and `[0,0]`), `mode` (`replace` (default) makes the lightmap the diffuse indirect term, `add` adds it to the probe or ambient diffuse). The mesh and every `MeshLods` level need `uv2`, the camera must name an indirect asset holding that lightmap, and `MeshMaterial.shader` must be unset; otherwise extraction fails with `render.lightmap.*`. Supplied data only. See [supplied lightmaps](rendering-indirect.md#supplied-lightmaps-uv2). |
| `LightmapStatic` | requires `MeshRenderer` or a light (`DirectionalLight`, `PointLight`, `SpotLight`, `AreaLight`); marks the mesh or light as static for lightmap baking. All fields optional: `density` (0.01..=100, 1; multiplier on the texels per metre of this mesh), `receive` (true; `false` gives the mesh no lightmap region, but it still blocks and reflects light for the others), `side` (`front` (default) is the side the normals point to, or the winding's front without normals; `back` is the opposite one, for example the inside of a room whose normals point out). On a light without a `MeshRenderer` these three must keep their defaults. Unknown keys and an out-of-range or non-finite `density` are rejected. Authoring data for [`engine project lightmaps`](rendering-lightmaps.md); rendering ignores the mark |
| `HiZOccluder` | requires `MeshRenderer`; optional `enabled` (true). Permits the mesh to write the certified Hi-Z occluder depth when the camera enables `engine.hiz.visibility`; native opacity, shader and budget checks may still reject it. See [Hi-Z camera visibility](rendering-hiz.md#camera-visibility-consumer). |
| `SpriteRenderer` | `texture` (required; a texture asset ID or `stream:<name>`, see [video.md](video.md#video-on-2d-sprites)); optional `size` `[1,1]`, `pivot` `[0.5,0.5]`, `tint` RGBA in `[0,1]` `[1,1,1,1]`, `source` and `frames` atlas rectangles `[x,y,w,h]`, `framesPerSecond` (0), `loop` (true), `layer` (0), `visible` (true) |
| `Camera2D` | optional `logicalSize` `[320,180]`, `pixelsPerUnit` (16), `center` `[0,0]`, `follow` (entity ID), `pixelSnap` (true) |
| `Camera3D` | optional `active` (true), `projection` tagged by `kind`: perspective uses `fov_y_radians`, `near`, `far`; orthographic uses `height`, `near`, `far`. Optional `spatial_aa` (`edge_threshold` and `strength`, finite numbers in 0..=1, defaults 0.12 and 0.75; absent or `null` = off, byte-identical output) enables the native spatial anti-aliasing filter, see [rendering-post.md](rendering-post.md#camera-spatial-antialiasing); `render_features["effects.spatial_aa"] = false` wins. Optional `upscaler` (`mode` `none` (default), `dlss_sr`, `native_temporal` or `auto_temporal`; `quality` `ultra_performance`, `performance`, `balanced`, `quality` (default) or `dlaa`; absent or `none` = byte-identical output) requests a temporal upscaler; `native_temporal` is the engine's own vendor-neutral resolve (anti-aliasing at `dlaa`, upscaling below it), see [rendering-temporal.md](rendering-temporal.md). Optional `screen_space_reflections` (absent or `null`: off; an object, `{}` for the defaults, enables `engine.ssr` unless `render_features["engine.ssr"]` is `false`): `max_steps` (1..=256, 64), `max_distance` (0 exclusive..=10000, 30), `thickness` (0 exclusive..=100, 0.5), `roughness_cutoff` (0 exclusive..=1, 0.4), `edge_fade` (0..=0.5, 0.1), `intensity` (0..=4, 1; 0 skips the pass); unknown keys and non-finite or out-of-range values are rejected. Reflects the opaque scene on built-in lit materials only (custom-shader and unlit materials are non-reflective) and yields to an enabled `engine.rt.reflections`; see [screen-space reflections](rendering-ssr.md). Optional `atmosphere` (absent or `null` = off, byte-identical output; `{}` = Earth-like defaults) adds a physically based sky, planet below the horizon, sun disks, aerial perspective on opaque and blended meshes and sky light on surfaces, driven by the first four directional lights, whose `lux` is then the sun above the atmosphere (their light on surfaces is reddened by the air): `planet_radius` and `atmosphere_radius` (metres, shell 100 m to 1e7 m thick), `rayleigh_scattering` (rgb, 1/m), `rayleigh_scale_height`, `mie_scattering`, `mie_absorption`, `mie_scale_height`, `mie_anisotropy` (-0.99..=0.99), `ozone_absorption` (rgb), `ozone_center_height`, `ozone_width`, `ground_albedo` (rgb 0..=1), `sun_angular_diameter` (radians, 0 hides the disk), `intensity` (0..=1000) and `aerial_perspective_scale` (0 disables aerial perspective); world `y = 0` is the planet surface and the altitude includes the floating origin; `render_features["engine.atmosphere"]` and `["engine.atmosphere.aerial"]` = `false` disable the passes, see [rendering-atmosphere.md](rendering-atmosphere.md). Optional `fog` (absent or `null` = off, byte-identical output; `{}` = pure height fog with the defaults) adds a participating-medium fog on meshes, the water surface, sky pixels and screen-space reflections, lit by the scene's lights (with their shadows, within 100 m of the camera; beyond that the first directional light only, unshadowed) plus the camera ambient and enabling `engine.fog` unless `render_features["engine.fog"]` is `false`: `density` (0..=10 1/m, 0.01; 0 disables), `height_falloff` (0..=1 1/m, 0.1), `base_height` (world metres, 0, floating origin included), `albedo` (rgb 0..=1), `anisotropy` (-0.99..=0.99, 0.3), `sun_intensity` and `ambient_intensity` (0..=1000, 1), `sky_distance` (0..=1e6 m integrated for sky pixels, 10000; 0 leaves the sky), `noise_amount` (0..=1, 0 = no noise), `noise_scale` (0.5..=1e5 m), `noise_distance` (1..=1e5 m), `noise_steps` (1..=64), `noise_seed` (u32) and `wind` (m/s per axis within +-200; the pattern advects with the runtime scene clock, not wall time); unknown keys and non-finite or out-of-range values are rejected; while the camera is under water only the air seen through the surface is fogged, see [rendering-fog.md](rendering-fog.md). Optional `clouds` (absent or `null` = off, byte-identical output; `{}` = the default layer) adds a ray-marched volumetric cloud layer over the sky and opaque meshes and in front of blended meshes and water (between two world altitudes, flat or around the planet of the camera's `atmosphere`, lit by the first directional light plus the camera ambient, composited after aerial perspective and before fog) and enables `engine.clouds` unless `render_features["engine.clouds"]` is `false`: `base_altitude` and `top_altitude` (world metres within +-1e7, 1500 and 3500, floating origin included, top above base by 1..=1e5 m), `density` (0..=1 1/m, 0.004; 0 disables), `coverage` (0..=1, 0.5; 0 disables), `albedo` (rgb 0..=1), `anisotropy` (-0.99..=0.99, 0.6), `sun_intensity` and `ambient_intensity` (0..=1000, 1), `multiple_scattering` (bool, true), `noise_amount` (0..=1, 1), `noise_scale` (1..=1e6 m, 1500), `noise_octaves` (1..=4, 3), `noise_seed` (u32), `wind` (m/s per axis within +-200; advects with the runtime scene clock, not wall time), `max_distance` (1..=1e6 m, 40000), `fade_distance` (0..=1e7 m, 0 = no fade), `primary_steps` (1..=96, 48), `light_steps` (1..=12, 6), `light_distance` (1..=1e5 m, 800), `planet_radius` (0 = flat, or 1e3..=1e8 m, 0; a camera with an `atmosphere` uses that planet), `shadow_strength` (0..=1, 0; above 0 the clouds shadow the sun on surfaces and in the fog and `engine.clouds.shadows` is enabled), `shadow_distance` (100..=1e5 m, 10000), `curl` and `erosion` (0..=1, 0; swirl of the noise and fine noise that eats into the edges), `weather` (absent or `null` = the same everywhere; an object with `cells` (2, 4, 8, 16, 32 or 64 noise cells, 16), `coverage_variation` (0..=1, 0.6), `density_variation` (0..=1, 0), `height_variation` (0..=1, 0.4), `seed` (u32, 0) and `offset` (`[x, z]` in metres within +-1e7) makes fairer and more overcast regions), `downscale` (1, 2 or 4, 1; edge in pixels of the block that shares a marched ray per frame) and `temporal` (bool, true; with a `downscale` above 1 fill the other pixels from earlier frames); unknown keys and non-finite or out-of-range values are rejected; not applied while the camera is under water, see [rendering-clouds.md](rendering-clouds.md). Optional `decals` (list of at most 64 world-space projected decals, default empty = off; each entry has `position`, `rotation` quaternion `[x,y,z,w]`, `half_extents`, `albedo`, `opacity`, `blend` (`multiply` or `paint`), `emissive`, `normal_opacity`, `roughness`, `roughness_opacity`, `max_angle`, `angle_fade`, `edge_fade`; unknown keys and out-of-range or non-finite values are rejected) enables `engine.decals` unless `render_features["engine.decals"]` is `false`; see [projected decals](rendering-decals.md). Requires `Transform`. |
| `MeshMaterial` | optional shader/texture asset IDs, RGBA `tint`, `unlit` and `transparent`; applies to mesh and sprite rendering. Built-in 3D lighting also accepts [subsurface](rendering-subsurface.md). See [scene rendering](rendering3d.md). |
| `ParticleEmitter` | requires `Transform`; all fields optional: `enabled` (true), `capacity` (1..=65536, default 1024), `spawn_rate` (per second, 0..=1e6, 100), `lifetime` `[min,max]` seconds (`[1,2]`, `0 < min <= max <= 3600`), `speed` `[min,max]` (`[1,3]`), `spread` (cone half angle in radians, 0..=1.5, 0.35), `spawn_extent` (0), `direction` (local axis, default `[0,1,0]`), `gravity` (world, `[0,-9.81,0]`), `drag` (0), `size` `[birth,death]` half size in metres (`[0.1,0.05]`), `start_color` and `end_color` linear RGBA (rgb 0..=1000, alpha 0..=1), `blend` (`alpha` or `additive`), `seed`, `collision` (null, or `{radius, bounce, friction, thickness}` to hit visible scene surfaces), `soft_distance` (metres, 0..=1000, 0), `texture` (catalog texture ID), `lit` (false). Unknown keys and out-of-range or non-finite values are rejected. The GPU simulates it once per scene tick, at most 16 enabled emitters and 262144 particles in total; spawns beyond `capacity` are dropped and counted. See [GPU particles](rendering-particles.md). |
| `FogVolume` | requires `Transform`, which places, turns and scales it; all fields optional: `enabled` (true), `shape` (`{"type":"box","size":[x,y,z]}` with full extents, default `[10,10,10]`, or `{"type":"sphere","radius":r}`; 0.01..=1e5 m), `density` (0..=10 1/m at the centre, 0.1), `albedo` (rgb 0..=1, `[0.8,0.85,0.9]`), `softness` (0..=1, 0.5; 0 is a hard edge, 1 fades to the surface). Extra fog that adds to `Camera3D.fog` or stands alone; at most 32 enabled per frame. Unknown keys and non-finite or out-of-range values are rejected. See [rendering-fog.md](rendering-fog.md#fog-volumes) |
| `Collider2D` | `size` (positive); optional `offset` `[0,0]`, `trigger` (false), `layer` (1), `mask` (4294967295) |

Rules enforced by validation:

- `SpriteRenderer` and `Collider2D` require a `Transform` on the same entity.
- `LightmapStatic` requires a `MeshRenderer` or a light on the same entity.
- Sprite atlas rectangles (`source` and each of at most 4096 `frames`) are measured
  in texture pixels from the top-left, have positive size and stay within 8192;
  `framesPerSecond` is in `[0, 1000]`.
- A scene permits at most one `Camera2D`. `follow` must name an entity in the same
  scene that has a `Transform`. `logicalSize` entries are 1-8192.
- `Collider2D` `layer` and `mask` are nonzero bitmasks; two bodies interact only
  when each body's layer intersects the other's mask.

Native game code can attach arbitrary additional components at runtime; those are
Rust types and are never serialized into the authored scene.

## Revisions and diagnostics

`Scene::revision()` is a BLAKE3 hash of the scene's serialized form. `SceneDocument`
requires the expected revision on every edit, undo, redo and save, so stale edits are
rejected, and saving replaces the file atomically. Failures are `Error` values with
`Diagnostic` entries holding a stable `code`, `severity`, `file`, `path` and
`message`; codes and paths are the machine contract and messages may change.
Schema version 1 is the baseline and has no migration; unsupported versions are
errors, and future format changes must define an explicit, tested migration.

## Extensible authored data

Scenes additionally support local quaternion/scale transforms, entity parents,
`EventBindings` and namespaced custom components. Project manifests may reference
a declarative `componentSchemas` file, a `scriptFunctions` file that declares the host
functions visual scripts may call ([Scripting](scripting.md#shared-script-core)) and `prefab` scene-fragment assets. Defaults
preserve existing schema-1 scenes. See [components and scene commands](meta-programming.md)
for formats, validation, cloning and runtime integration.

`engine.ScriptGraph` and `engine.TextScript` components attach a `script_graph` graph asset or
a `text_script` asset to an entity with a fuel budget, explicit read/write/emit capabilities and a
fault policy; scene validation checks the referenced asset, the source and that capability names
are catalog components ([Scripting](scripting.md)).

Built-in `engine.SequencePlayer` components embed authored cinematic timeline JSON with
an explicit entity binding list. They use the same versioned custom-component envelope,
validation and prefab remapping, with a 64 KiB component bound. See [cinematic sequences](cinematics.md)
for tracks, camera cuts, native controls, event crossings and authority rules.
