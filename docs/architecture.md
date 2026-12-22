# Architecture

This page describes the engine as it exists in the Rust workspace. Per-crate
READMEs under `crates/` are the detailed contract for each layer; this page shows
how the layers fit together; [Design decisions](#design-decisions) records why the
engine is built this way.

## Layers

| Layer | Responsibility |
| --- | --- |
| `engine-ecs`, `engine-core` | ECS facade, worlds, schedules, simulation time, lifecycle and CPU profiles |
| `engine-log`, `engine-platform` | Logging/history and explicit host capability contracts |
| `engine-cpu` | CPU topology, thread pinning and the task-pool thread-affinity plan ([Threading](threading.md)) |
| `engine-assets` | glTF/GLB import, fingerprints and typed asset ownership |
| `engine-physics`, `engine-animation`, `engine-navigation` | Independent simulation libraries without ECS or window ownership |
| `engine-sequencer` | Deterministic authored timeline clocks, transform/FOV curves, camera-cut state and bounded marker crossings; project bindings own ECS authority and cleanup |
| `engine-text` | Independent CPU text library (fonts, shaping, layout, caret, glyph atlases) without ECS, window or GPU ownership |
| `engine-ui-render` | GPU render features of the game UI (SDF text, 3D world panels and text, colour-vision filter) as `engine-render-pipeline` features; reads draws that `engine-project` publishes, depends on no windowing code |
| `engine-locale` | Independent localization library (Fluent string tables, fallback, pseudo-localization, settings descriptor) without ECS, window, GPU or file-system ownership |
| `engine-network` | Owned network endpoints, validated input/state and bounded transport work |
| `engine-audio` | Clips, mixer, spatial sources, binaural/reverb/Doppler acoustic DSP and native CPAL output |
| `engine-acoustics`, `engine-acoustics-gpu` | Acoustic world, CPU ray-traced propagation and the GPU ray-query/compute tiers; the host injects the GPU tiers into `engine-project` |
| `engine-bvh` | Shared home of the deterministic BVH, ray tests and random streams of the CPU ray tracers (`engine-acoustics`, `engine-lightmap`) |
| `engine-lightmap` | Offline CPU lightmap baker as a pure library; only `engine-tooling` depends on it, through its default feature `lightmap`. Generated games link `engine-tooling` without default features, so they do not compile it ([decision](decisions/lightmap-baker.md)) |
| `engine-graph`, `engine-ai` | Independent graph document model with node registries and edit operations, and the behavior tree compiler/executor built on it; no ECS, window or GPU ownership (`engine-project` binds them to the runtime) |
| `engine-render`, `engine-render-wgpu` | GPU-free rendering contract and real wgpu implementation |
| `engine-project` | Authored schemas/catalog, runtime adapters, events, UI, content extraction and scene documents; split as in [engine-project crate layout](#engine-project-crate-layout) |
| `engine-project-core` | The core layer of `engine-project`: errors, schema and catalog, authored components and validators, content, persistence, input, events and the runtime kernel; use it through `engine-project` |
| `engine-project-ui` | The game UI layer of `engine-project`: UI interaction, styling, data binding, text shaping, accessibility, captions, localization, input remapping and world text; use it through `engine-project` |
| `engine-project-net` | The networking layer of `engine-project`: sessions, snapshot and delta replication, remote calls, lag compensation and voice; use it through `engine-project` |
| `engine-project-sim` | The simulation layer of `engine-project`: physics and its features, animation, mesh deformation, navigation and crowds; use it through `engine-project` |
| `engine-project-world` | The world layer of `engine-project`: terrain, foliage, water, level streaming, procedural content, large-world coordinates, tilemaps and the cinematic sequencer; use it through `engine-project` |
| `engine-project-logic` | The game logic layer of `engine-project`: AI, gameplay abilities and progression, and the script hosts; use it through `engine-project` |
| `engine-desktop` | Window/input/device lifecycle, 2D/3D rendering and headless execution |
| `engine-editor`, `engine-mcp` | Human and agent interfaces over the same scene/document contracts |
| `engine-tooling` | Cargo compilation, process/generation ownership, packaging and CLI/MCP execution tools |

Foundation libraries do not depend on authoring or application hosts.
`engine-core` contains no project schema, window, renderer, audio device, compiler
or editor. `engine-audio` has no ECS
dependency; `engine-project` owns entity attachments and listener lifecycle while the
desktop host owns the `AudioEngine` and shares its cloneable `AudioControl`.

### engine-project crate layout

The [project split decision](decisions/engine-project-split.md) layers `engine-project`
into the crates below. The core holds the document half of every area
(authored component types, descriptors, validation, asset loaders); each area crate holds its runtime half (ECS systems,
services, extraction). `engine-project` stays the top crate and re-exports
every moved module at its old path, so `engine_project::<module>::<item>` and
`engine::project` paths do not change. A module split between the core and an area
crate keeps one path: the area crate's module re-exports its core half by name, and
`scripts/ci/check-project-layers.sh` rejects glob re-exports from another project
crate, so no local item can shadow a re-exported one. The same script, a step of the
Format and Clippy job, enforces the table's dependencies between the layer crates in their
manifests, and rejects a module of `engine-project` that belongs in a layer crate or that none
of its lists names. The document halves of the areas and of
`acoustics`, `video` and `xr` are files of the core at the area's path
(`crates/engine-project-core/src/world/terrain/component.rs`, for example). A core item that
only the other project crates use is `#[doc(hidden)] pub`. An inherent method must be in the
crate of its type, so what `UiTree::layout` and `UiRoot::extract_draws` need (layout, widget
chrome, the text contract with the bitmap backend, and draw extraction) is in the core too;
the shaping text backend, interaction and ECS integration are not. The compile-only test
`crates/engine-project/tests/public_paths.rs` names every item path used outside the
crate, so a dropped path fails the test run. Area and core crates never name `Runtime`: code
that needs live runtime state takes the kernel's `RuntimeHost` trait. The functions that
build a `Runtime` belong to the top crate at their old paths: `simulation::physics::query_scene`
and `debug_scene` are in its local `simulation` module, and `world::water::sample_scene` is in
its local `world` module. These two modules re-export everything else of `engine-project-sim`
and of the `world` module of `engine-project-world` by name. A new public item of
`engine-project-sim` therefore also needs its name in `crates/engine-project/src/simulation/`,
and a new item directly in `world` or in `world::water` its name in
`crates/engine-project/src/world/`.

| Crate | Responsibility | Depends on (project crates) |
| --- | --- | --- |
| `engine-project-core` | Project errors and diagnostics, `schema` (`Project`, `Scene`, load and validation), component catalog, content, persistence, input, events, the scheduled events (`ScheduledEvent`, `EventSchedule`, `EventTrace`), transforms, render component data, the runtime kernel (`AuthoredId`, `EntityLookup`, `ProjectResource`, `WorldOrigin`, the `RuntimeHost` trait, spawning, the draw-frame types such as `RenderFrame` and `Draw`, and the native-script registry: `NativeScript`, `ScriptRegistry`, `register_script`), prefab expansion (`prefab_entities`), every area's document half, UI layout and draw extraction, and thread affinity (`threading`) | none |
| `engine-project-ui` | Retained game UI tree, accessibility, captions, remapping UI, localization and world text | core |
| `engine-project-net` | Authoritative sessions, replicas, delta, lag compensation and voice | core |
| `engine-project-sim` | Physics, animation, navigation and crowd adapters | core, net |
| `engine-project-world` | Coordinates, terrain, foliage, water, tilemaps, PCG, streaming and sequencer bindings | core, net, sim |
| `engine-project-logic` | AI, gameplay abilities and progression, script hosts | core, sim |
| `engine-project` | `Runtime` (start-up, tick, extraction, scheduled-event enqueueing and delivered-event access), the headless scene runs (`query_scene`, `debug_scene`, `sample_scene`), `SceneDocument`, acoustics, audio, video, XR and ML adapters; re-exports | all of the above |

`Runtime::start` stays in `engine-project` and still builds the task pools through
`engine_project_core::threading` before the first schedule runs, so the start-up order
in [Threading](threading.md) does not change.

## One Rust type universe

A game is an external Cargo crate. The tooling compiler builds the game and the
engine crates together into one executable (a "generation"). Public engine types,
game components, resources, system sets and render passes therefore all live in the
same Rust type universe, and gameplay calls are ordinary native calls. They do not
cross a dynamic-library Rust ABI or interpreter boundary. Authored metadata and
network snapshots remain serialized data, not executable Rust. Native game
code runs with the user's normal process privileges; compilation is not a sandbox.
Reloading means compiling and launching a new generation, which restarts game
state. See [Scripting](scripting.md) and [Project commands](commands.md).

## ECS and the scheduling model

`engine-ecs` does not implement ECS storage, queries or an executor. Bevy ECS owns
entities, components, resources, archetypes, queries, change detection, deferred
`Commands` and the access-aware parallel executor. `engine-ecs` re-exports `bevy_ecs`
and `glam`, and `engine-core` re-exports `engine-ecs`, so the engine and game code use
one dependency identity.

The executor runs on bevy's process-global compute task pool. `Runtime::start` builds
it (and the async-compute and IO pools) through `engine-cpu` before the first schedule
runs, from the project's `threading.affinity` and the player's override; see
[Threading](threading.md).

`EngineApp` owns two worlds: a simulation world and a separate render world. It
exposes one schedule per `Stage`: `Startup`, `Update`, `PostUpdate`, `Extract`,
`Render` and `Shutdown`. Native code adds ordinary Bevy systems directly:

```rust
use engine_core::bevy_ecs; // the Component derive refers to `bevy_ecs` by name
use engine_core::prelude::*;

#[derive(Component)]
struct Distance(f32);

fn advance(time: Res<Time>, mut distances: Query<&mut Distance>) {
    for mut distance in &mut distances {
        distance.0 += time.dt * 2.0;
    }
}

let mut app = EngineApp::new();
app.world_mut().spawn(Distance(0.0));
app.schedule_mut(Stage::Update).add_systems(advance);
app.run_fixed(60, 1.0 / 60.0)?;
# Ok::<(), engine_core::Error>(())
```

Ordering is a dependency graph, not wall-time batching:

- Use `.before()`, `.after()`, `.chain()` and `SystemSet` labels to order systems.
  Systems with non-conflicting access run in parallel.
- Cycles and unordered conflicting accesses produce a returned diagnostic for the
  stage before any system runs, instead of silently misordering work.
- Deferred commands are published at schedule completion and at Bevy's ordered
  visibility boundaries. A system sees structural changes only after an explicit
  ordering edge (or the end of the schedule) publishes them.
- Ordering labels must be populated in the same schedule; Bevy does not diagnose
  every absent label or cross-schedule reference, so test the order you rely on.
- Time is simulation time: `Time { dt, elapsed, tick }` advances before Update and
  is never derived from the wall clock. `dt` must be finite and positive.

### Lifecycle

`startup()` runs startup once. `tick(dt)` starts a new app automatically, advances
time, then runs Update, PostUpdate, Extract and Render. `run_fixed(ticks, dt)` runs
without sleeping and attempts shutdown after success or a returned error. `shutdown()` is
idempotent; a stopped or failed app cannot restart, so create a fresh generation.
`RuntimeControl::request_stop()` (callable from simulation and render systems) and
the app's `request_stop()` take effect after the current phase. System panics stay
panics for the supervising process; the engine makes no recovery promise for
arbitrary native code failure.

`tick_with_post_update(dt, closure)` runs a fallible host closure after the
PostUpdate schedule and before Extract. `tick(dt)` supplies a no-op closure.
The authored runtime uses this boundary for animation, navigation, physics and
world-transform refresh after native Update systems. A returned service error
marks the generation failed and skips extraction/render. The measured PostUpdate
sample includes both the schedule and closure. See [Authored simulation](simulation.md).

For a render thread the tick also runs in two halves. `tick_update(dt, closure)`
starts the app if needed, advances time and runs Update, PostUpdate and the closure;
it never touches the render world, so it may overlap the previous tick's render.
`tick_extract()` is the sync point: it runs Extract on the caller's thread and lends
the render half out as a `RenderJob`, a `Send + 'static` bundle that owns the render
world (with the tick's `Time` and `RuntimeControl` snapshots) and the Render schedule.
`RenderJob::run()` executes Render on whichever thread holds the job, and
`finish_render(job)` gives the render world and schedule back, returns a render
error (marking the app failed) and turns a render stop request into shutdown. The next
`tick_extract()` refuses to run until the previous job is back, so extraction never
races rendering. Render systems run against the job's render world and, being
`'static`, cannot capture a borrow of the simulation world. A compile-fail doctest on
`RenderJob` shows this, with a compiling sibling (the same system capturing an owned
value) as its control; stable rustdoc does not check compile-fail error codes, so the
pair, not an error number, is what ties the failure to the borrow. The job borrows
nothing from the app, so a render thread that owns only the job has no path to the
simulation world. Dropping a lent job instead of returning it (for example when a
render system panics on the render thread) loses the render world and Render
schedule: that app can no longer extract or tick, so the host calls `shutdown()` and
builds a new app. While a job is lent, `render_world()` and
`schedule_mut(Stage::Render)` see empty placeholders and `tick()` is refused.
`finish_render` discards those placeholders: anything written to the placeholder
render world or set on the placeholder schedule is lost, and systems added to the
placeholder schedule are reported as an `InvalidState` error (as context on the render
error when the job also failed). With pipelining off, `tick()` and
`tick_with_post_update()` keep the in-order sequence above, unchanged. A split tick's
frame profile covers Update, PostUpdate and Extract, timed as the two halves' measured
work, so host time between `tick_update()` and `tick_extract()` is not counted; its
Render sample joins the stage aggregates when the job returns.

`EngineApp::profile()` copies bounded CPU frame history and stage aggregates.
Measurements use a monotonic native clock, while gameplay still uses fixed
simulation time. They do not measure GPU execution or host work outside core
ticks; see [CPU profiling](profiling.md).

### Buffered values

`Current<T>` and `Next<T>` are ordinary distinct components. Systems may read
`Current` while others write `Next`; `publish_buffered::<T>` copies changed values
into `Current` and is ordered with normal graph edges after the required readers
and writers.

### Render extraction

`app.extract_component::<T>()` registers change-driven extraction of a cloneable
native component into the render world. Removals propagate, unchanged values are
not cloned, and `render_snapshot().entity_for(source)` maps a simulation entity to
its render entity. These identities belong to different worlds and are not
persistent authored IDs. Custom extraction jobs should order against
`ExtractionSet::Components`. Render systems run on the render world, which holds a
snapshot of simulation data plus `Time` and a `RuntimeControl` snapshot.

### Identity

Authored entity and asset IDs (strings such as `entity:player`, `asset:player-mesh`)
are stable and stored in project files. ECS `Entity` handles are generation-aware
runtime values and are never persisted. `engine-project` keeps the mapping
(`AuthoredId`, `EntityLookup`).

## Authored runtime

`engine-project` loads a schema-1 project (see [Project format](project-format.md)),
spawns scene entities as Bevy entities with native components (`Transform`,
`Script`, `MeshRenderer`, `SpriteRenderer`, `Camera2D`, `Collider2D`) and drives
registered `NativeScript` callbacks. It also provides:

- local TRS hierarchies, a versioned component catalog with typed Rust adapters,
  bounded callback events and prefab cloning ([Meta-programming](meta-programming.md));
- deterministic 2D collision and triggers ([2D gameplay](gameplay2d.md));
- opt-in authored rigid-body, animation and navigation components over independent
  libraries; dynamic bodies, remote replicas and native code have explicit pose
  ownership constraints ([Authored simulation](simulation.md));
- action mapping, modal UI, and retained game controls with shared input/callback
  routing ([Input](desktop-input-ui.md), [Game UI](game-ui.md));
- explicitly attached authoritative network sessions and allowlisted remote
  replicas ([Multiplayer](networking.md));
- audio attachment, durable saves and separate settings ([Audio and persistence](desktop-services.md));
- CPU render extraction to a `RenderFrame` consumed by the desktop renderer
  ([Desktop rendering](desktop-2d-rendering.md));
- `SceneDocument`, a revision-checked editable scene with undo/redo and isolated
  play clones, used by the editor and the MCP adapter.

`engine-assets` imports bounded glTF/GLB data into a device-independent scene
representation with dependency fingerprints. Its typed generational handles are
process-local; project asset IDs remain stable authored identity. Import support
does not imply that every retained glTF property is drawn by the renderer.
See [Asset pipeline](asset-pipeline.md).

### Cost of entities the engine does not know

A game keeps entities that carry no engine component (a factory's idle buildings, a crowd
of distant agents). The authored runtime does not pay for them: the per-tick and
per-frame passes of `engine-project` are typed queries over the components they consume
(`crate::walk`, built on `With<..>` filters), so Bevy skips whole archetypes that lack
them and the cost of a pass follows the number of entities it works on, not the size of
the world. Only diagnostics count all entities (`Runtime::try_snapshot`). `refresh_world_transforms` is change driven: it recomputes the entities whose
`Transform` or `Parent` changed since the previous refresh and their descendants, so an
entity that does not move costs one change check per tick and no `WorldTransform` write.
Shader sources of `MeshMaterial`s are read or compiled once per runtime
(`Runtime::reload_shader_asset` drops one). `Runtime::extract_scene_sprites` extracts only
the sprite layer, which a presenter keeping a history of past frames needs for every tick;
`extract_scene_frame` builds the full 3D frame once per presented frame. The
`runtime_entity_walk` test measures 200,000 such entities against `Runtime::tick` and
`extract_scene_frame` (see [Testing](testing.md)).

### Cost of mesh geometry

Under an active `Camera3D` the frame carries a mesh as the shared `Arc<Mesh>` (an authored
asset or an entity's `GeometryOverride`) plus the entity's world matrix, and the renderer
keys its GPU buffers by that `Arc`, so a mesh is uploaded once and transformed on the GPU.
The 2D layer of the same frame (`extract_frame`, which clones a mesh and bakes the world
transform into its vertices) skips every `MeshRenderer` the 3D pass draws, so extracting
such a mesh costs the entity, never its vertices; only meshes that stay 2D (without a 3D
camera, or generated tilemap chunks of a lit 2D scene) are baked. The
`runtime_mesh_extraction` test measures 100 meshes of 200 and of 20,000 vertices (see
[Testing](testing.md)). A game that rebuilds a mesh keeps the cost of building it, and a new
`Arc` is uploaded again; reuse the `Arc` while the geometry is unchanged.

**Culling before copying.** The 3D pass decides which meshes are drawn before it reads
or copies anything else of an entity (`runtime/cull.rs`). In order: the entity is not drawn
by the 3D pass (no `Transform`, the intact mesh of a fractured entity whose fragments draw, a
chunk of a lit 2D scene), then its world box (the mesh's local box, computed once per mesh
`Arc` and cached, under the entity's world matrix) against the active camera's frustum. Only
what passes gets its material, textures, shader and lightmap read into the frame. The test is
conservative: the frustum is built for an output up to 4:1 wide and widened by 5 cm; a mesh
outside it stays when it can cast a shadow into it (the ray from the mesh away from each
shadow-casting light, as long as the light's range, against the frustum widened by the mesh's
radius); a mesh with a custom material shader is never rejected (the shader may move its
vertices); nothing is rejected under a camera with `RayTracing`, in an XR session
(`XrSettings` enabled or an `XrTracking` resource), or after `Runtime::set_frustum_culling(false)`.
A host that draws the frame from a camera other than the active `Camera3D` (the editor's
viewport does) must turn the culling off. `Runtime::extraction_stats` reports, for the last
extraction, the mesh renderers seen, those the 3D pass does not draw, those outside the
frustum, those kept for a shadow and those drawn. Meshes have no visibility flag or render
layer; when they get one it belongs in the first stage.

**Retained records and dirty copy.** The runtime keeps one render record per mesh renderer
between extractions (`runtime/retained.rs`): the `MeshDraw3D` the entity contributes, its
authored LOD/occluder options, its cached world box and the flags the culling needs. An
extraction walks the mesh renderers with one typed query that compares change ticks and checks
which components exist, and rebuilds from the world only the records of entities whose
`MeshRenderer`, `GeometryOverride`, `MeshMaterial`, `MeshLightmap`, `MeshLods`, `HiZOccluder`,
`AuthoredId`, `Transform` or `Parent` changed since the previous extraction, whose set of those
components changed, or that have an ancestor whose `Transform` or `Parent` changed. Records of
entities the walk did not meet (despawned, or without a `MeshRenderer`) are dropped; the culling
then runs over the records and only the drawn ones are cloned into the frame. A static scene
therefore costs a tick comparison per mesh renderer plus the clone of what is drawn; moving
one entity rebuilds one record.

- The change ticks belong to the retained state (the tick of the previous successful
  extraction, as a system keeps its own), so `extract_scene_frame` stays `&self`, an
  extraction that was skipped (an occluded window) loses nothing and an extraction that
  failed is looked at again. A scene transition, a change of the 2D lighting or fragment
  renderer, `Runtime::reload_shader_asset` or a very long gap in ticks rebuilds every record.
- Rebuilt on every extraction because they depend on more than the entity: a mesh with a
  streamed texture, a lightmap (checked against the camera's indirect asset) and a generated
  tile chunk. The records do not depend on the camera or the lights; the culling does, and it
  is not retained.
- Not covered by the change check: an ancestor that loses its `Transform` while a descendant
  keeps its record (resolving the descendant would fail; the record stays until something about
  it changes). Authored parents are found through `EntityLookup`, whose change rebuilds every
  parented record.
- `Runtime::extract_scene_frame_from_scratch` rebuilds everything first and is the reference
  the property test compares against. `Runtime::extraction_stats` reports changed, copied,
  retained, outside the frustum and drawn.
- Only the 3D mesh draws are retained. Sprites, UI, world text and lights are still rebuilt each
  frame.

*Shape for a render thread.* The records are the unit a pipelined renderer keeps: a
`Runtime::extraction_delta()` lists the entities whose record was rebuilt (`upserted`), those
dropped (`removed`) and whether everything was rebuilt (`reset`), so a render thread holding
copies of the records is sent only that (the records of the upserted entities, the ids removed)
plus the per-frame camera, lights and culling inputs, and culls and assembles the frame on its
own side. `MeshDraw3D` is `Arc`-based and `Send`, so a record crosses threads without copying
mesh or texture data.

## Desktop host

`engine-desktop` runs a `Runtime` on the process main thread with winit and wgpu.
`headless: true` runs fixed 1/60-second ticks without a window, GPU, gamepad or
audio device, which is how tests and the CLI's `--headless` mode run. Visible runs
create a window, sample keyboard, mouse and gilrs gamepad input, open CPAL audio
through `engine-audio`, and present real frames. Simulation and presentation are
decoupled: the runtime always advances in fixed 1/60-second ticks (a capped
accumulator runs zero, one or a few per redraw), while each 2D redraw blends the
last two ticks' translations by how far the clock is between them. That blend is
presentation only and never feeds back into the
simulation. The 3D path uses the latest simulation tick. See
[Desktop rendering](desktop-2d-rendering.md) for the render contract and the
native extension points.

## Rendering

`engine-render` is a thin adapter that keeps the renderer independent of wgpu types
and makes rendering testable without a GPU. A `RenderDevice` owns typed shader,
mesh and texture handles, validates draws against reflected WGSL and defers
destruction across frames in flight; `RenderCommandBuffer` orders draws serially or
by stable `(producer, draw)` keys. `RecordingBackend` is the deterministic headless
backend used by tests. `engine-render-wgpu` is the only GPU backend: wgpu already
abstracts Vulkan, DX12, Metal and GL, selected with `WgpuBackends` or
`ENGINE_RENDER_BACKEND`, so there is no separate native-API backend.
The 3D scene renders through `engine-render-pipeline` (wgpu-specific by
design); native render features plug into its stages. See
[Render architecture](rendering-architecture.md) and
[Desktop rendering](desktop-2d-rendering.md).

The desktop scene path combines a depth-tested 3D pass with the 2D/UI overlay in
one submission. `Camera3D` provides perspective or orthographic projection;
`MeshMaterial` selects textures, tint, unlit/lit behavior and custom WGSL. Opaque
objects write depth; transparent objects test depth and sort by object origin.
The built-in shader is metallic-roughness PBR with optional base-color, normal and
metallic-roughness textures, lit by clustered directional, point, spot and area
light components with cascaded, spot and cube shadows in a shadow atlas
([lights and shadows](rendering-lights.md)); skinned meshes are deformed on the
CPU. Image-based lighting and GPU skinning are not provided. Supported shader bindings,
materials and limits are in [3D scene rendering](rendering3d.md). The optional
`engine-dlss` crate (see [DLSS](dlss.md)) is a standalone Super Resolution library,
not part of the default render path.

## Editor and agent authoring

The egui/eframe desktop editor targets Windows, Linux and macOS. Its hierarchy,
numeric TRS controls and validated JSON inspector use `EditorController` and
`SceneDocument`; MCP edits use the same catalog, revisions, validation and
transactional operations. Data descriptors describe serialized components;
registered Rust adapters supply executable behavior. JSON schemas cannot execute
arbitrary game code by themselves.

The editor renders a real scene through the engine's offscreen GPU path and
uploads the readback image to its UI. Orbit/pan/zoom, origin-based selection and
translation gestures operate on that preview, with one undoable document command
per completed drag. Preview does not tick gameplay. Play compiles and launches an
isolated process generation. The readback viewport and origin-proximity picking
are deliberate current limits; they are not a direct GPU texture bridge or
object-ID picking system. See [Portable editor](portable-editor.md).

## Tooling

`engine-tooling` compiles the game crate with Cargo, fingerprints generations,
keeps the last good generation when a candidate fails, builds asset indexes,
validates WGSL and creates relocatable packages. The `engine` binary installs the
`engine-log` subscriber at startup (stderr only) and registers the execution MCP
tools (`project_build`, `project_run_headless`, `render_screenshot`) through
`engine_mcp::ToolProvider` when `engine mcp` runs with `--allow-exec`. See [Project commands](commands.md),
[Desktop packages](desktop-packaging.md), [Editor](editor.md) and [MCP](mcp.md).

Cargo is the build system for every engine crate and generated game executable.
The CLI also exposes `platform` capability reports. Packages record their native
packaging host and launcher; they are directory deployments, not cross-platform
binaries, signed installers or platform-store submissions. Platform scope is
Windows, Linux and macOS desktop. The portable-library WebAssembly job proves
compilation only. See [Platforms](platforms.md).

## Design decisions

These decisions replaced the earlier C++ implementation and remain the basis of the
current design:

- **ECS:** Bevy ECS replaces EnTT and the custom wall-based job scheduler. Native
  component types and newtypes replace tag-parameterised component aliases; graph
  ordering with access-aware parallel execution replaces wall batching, and invalid
  graphs are rejected rather than silently misordered.
- **Windowing and GPU:** winit replaces GLFW. Rendering goes through a Rust GPU
  backend with real device errors, resize and shutdown behaviour.
- **Gameplay code:** Lua is replaced by external Rust crates compiled on demand with
  the engine into one native generation sharing one Rust type universe. No Rust
  objects cross independently compiled library boundaries, and a failed candidate
  build never destroys the last working generation. Data-driven scripts are
  additive, not a second type universe: `script_graph` visual scripts run in the
  bounded `engine-script` VM and Rhai text scripts in a restricted, fuel-budgeted
  engine (feature `text-scripting`); both touch the world only through declared host
  functions and the component catalog, with staged commits and a last-good reload
  ([Scripting](scripting.md)).
- **Identity:** authored asset/entity IDs stay separate from generation-aware ECS
  handles.
- **Platforms:** native desktop hosts target Windows/Linux/macOS, with Windows
  local verification and Linux/macOS validation tracked separately. Mobile, web
  and console hosts are out of scope.
- **Libraries:** serde_json replaces picojson, `image` replaces stb_image, CPAL and
  Hound provide audio output and WAV decoding, and `tracing` (via `engine-log`)
  replaces the C++ logger.

## Production scope

The workspace supplies working feature foundations with explicit failure paths,
not AAA readiness or full parity with a mature commercial engine. Important gaps
include image-based lighting, animation
retargeting, crowd avoidance, multiplayer prediction/matchmaking/NAT
traversal, DLSS Frame Generation/Ray Reconstruction/neural rendering,
text-input/accessibility UI, and platform-certified distribution. Domain docs
state exact supported subsets; [animation pose graphs](animation-graph.md)
cover state transitions, 1D/2D blend spaces and rotation-only two-bone IK. Passing unit tests, a local GPU test and compiling
portable libraries establish different properties; none substitutes for platform
deployment, content-scale profiling or interactive acceptance.
