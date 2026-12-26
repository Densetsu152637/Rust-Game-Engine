# Render architecture and extension API

Design record and contract of the 3D frame graph (`engine-render-pipeline`),
the render extension API other crates build on, the HDR scene-colour pipeline,
WGSL module composition, the material shader contract and device feature
composition. Status: implemented and GPU-tested on Windows / RTX 5080 (Vulkan).

## Decision

The 3D scene renders through a new wgpu crate, `crates/engine-render-pipeline`,
which owns pass ordering, per-view data, HDR targets, the light-list layout,
instanced draw submission and shader composition. Other crates add **render
features** (one or more passes in a named stage) without editing renderer
internals. `engine-desktop`'s `GpuRenderer` is the host: it converts the
authored scene into pipeline inputs, runs DLSS through host hooks, and draws 2D
sprites/UI as the `engine.sprites` overlay node.

| Crate | Owns | Depends on |
| --- | --- | --- |
| `engine-render-wgpu` | `GpuContext`, device creation, `GpuRequirements` / `DeviceFeatureRequest` composition, the sprite backend | `engine-render` |
| `engine-render-pipeline` | features, stages, `ViewData`, `LightList`, `FrameTargets`, instancing, `ShaderComposer`, material contract, built-in mesh path, texture streams | `engine-render-wgpu`, `bevy_ecs` (no `engine-project`) |
| `engine-render` | backend-neutral sprite/UI commands, `RecordingBackend` | — |
| `engine-desktop` | `GpuRenderer` host, scene conversion, DLSS SR/FG, sprites, XR eyes, windows | all of the above |

`engine-render-pipeline` does not depend on `engine-project` so world,
animation, editor and rendering crates can depend on it without cycles
(`engine-project` depends on `engine-animation`). Mesh and texture data enter as
`GpuMesh` / `GpuTexture`; the desktop host uploads engine `Mesh`/`Texture`
snapshots.

### Why the backend-neutral layer stays for 2D

`engine-render` + `RecordingBackend` keep deterministic, GPU-free command
recording for sprites/UI and byte-identical cross-API sprite readbacks (GL
included). Its per-draw uniform model cannot express instancing, storage
buffers, HDR targets or features, so the 3D path left it. Headless
(`OffscreenSprites::headless`) frames still validate 3D meshes, materials and
shaders completely but do not draw them.

### Rejected alternatives

- **Extend `engine-render` with instancing, storage buffers and passes.** Every
  feature would need a neutral abstraction plus a recording-backend twin;
  features need raw wgpu (compute, ray query, custom layouts) anyway.
- **Keep the 3D path in `engine-desktop` and expose hooks there.** Domain
  crates would have to depend on the desktop host (winit, audio, DLSS).
- **A full render graph with automatic resource aliasing.** More machinery than
  the stage list needs today; stages plus named constraints are deterministic
  and debuggable. Revisit when transient-resource memory matters.
- **`naga_oil` for composition.** An in-house `#import` resolver (about 100
  lines) avoids a dependency tied to naga versions (naga is pinned to 30.0.1).

## Frame structure

Per view, in order (render size until Upscale, output size after):

| Stage | Built-in features | Notes |
| --- | --- | --- |
| `Prepare` | `engine.lights.clusters`; optional `engine.atmosphere.lighting` and `engine.atmosphere.aerial.volume` (host-registered, on with the atmosphere pass they belong to) | uploads, compute (no target bound); the atmosphere features fill the sky volume that `engine::lighting` reads ([rendering-atmosphere.md](rendering-atmosphere.md#sky-light-on-surfaces)); `engine.clouds.shadows` fills the shadow map of the clouds ([rendering-clouds.md](rendering-clouds.md#shadows-and-light-shafts)) |
| `Shadow` | `engine.shadows` | shadow casters into the view's shadow atlas layers |
| `Prepass` | `engine.prepass.normals`, `engine.prepass.motion`; `engine.rt.shadows`, `engine.rt.ao`, `engine.rt.reflections`, `engine.rt.gi` (desktop host, disabled by default) | prepasses run only when a running feature (or the host) needs them; the RT features write the screen-lighting inputs ([rendering-raytracing.md](rendering-raytracing.md#frame-integration)) |
| `OccluderDepth` | `engine.hiz.depth` | certified current-frame occluders into a separate depth texture; idle unless the camera enables `engine.hiz.visibility` ([rendering-hiz.md](rendering-hiz.md#camera-visibility-consumer)) |
| `Visibility` | `engine.hiz.visibility` (disabled by default) | Hi-Z pyramid of that depth, conservative queries and GPU compaction into indirect opaque draws |
| `Opaque` | `engine.decals.material` (disabled by default; on while a decal has a normal or roughness response), `engine.opaque` | that response as a target the lit material reads ([rendering-decals.md](rendering-decals.md#normal-and-roughness-response)); then instanced opaque engine meshes, or the compacted indirect draws when `Visibility` ran |
| `Sky` | optional `engine.atmosphere` (host-registered, disabled by default) | background after opaque geometry; the atmosphere adds sky, planet and sun disk where depth is still at the far plane ([rendering-atmosphere.md](rendering-atmosphere.md)) |
| `OpaqueEffects` | `engine.surface_material`, `engine.decals` (disabled by default; on when `ViewData::decals` is non-empty), `engine.ssr` (disabled by default), optional `engine.atmosphere.aerial`, `engine.clouds` and `engine.fog` (host-registered, disabled by default) | full-image render-size HDR effects; each reads the current scene colour and writes a distinct destination. `engine.surface_material` describes the visible built-in lit surfaces and `engine.decals` projects oriented-box decals onto scene depth and modulates the lit colour ([rendering-decals.md](rendering-decals.md)) and `engine.ssr` traces screen-space reflections over them ([rendering-ssr.md](rendering-ssr.md)); `engine.ssr` yields to an enabled `engine.rt.reflections` (the desktop host leaves RT reflections off when it has no RT device); the stage order is decals, then SSR, then aerial perspective (so reflections show decals and both are fogged); aerial perspective runs after SSR and tints opaque geometry by view distance, then `engine.clouds` (`.after` both) ray-marches a volumetric cloud layer over the sky and the tinted geometry (scene depth occludes and limits it), then `engine.fog` (`.after` all of them) fogs opaque geometry, sky pixels and the clouds by height fog with optional wind-advected noise (transparent geometry is untouched by any of them; the built-in material applies aerial perspective to blended meshes itself), see [rendering-atmosphere.md](rendering-atmosphere.md), [rendering-clouds.md](rendering-clouds.md) and [rendering-fog.md](rendering-fog.md) |
| `Transparent` | `engine.transparent`; `engine.particles` (disabled by default; on while any emitter has spawned) | blended engine meshes, back to front; then GPU particle billboards, depth-tested and blended into the HDR colour. The particle simulation is not a stage: it runs once per scene tick through `ScenePipeline::advance_particles` ([rendering-particles.md](rendering-particles.md)) |
| `Upscale` | `engine.upscale`; optional `effects.temporal_resolve` | bilinear when sizes differ; a host (DLSS) may replace the stage; the native temporal resolve (single winner, supersedes `engine.upscale`) reprojects a per-view history ([rendering-temporal.md](rendering-temporal.md)) |
| `PostProcess` | `engine.post`; optional `effects.dof`, `effects.motion_blur`, `effects.spatial_aa` | HDR ping-pong at output size; spatial AA is the last HDR filter, before Tonemap and without touching Overlay/Composite ([placement and DLSS rules](rendering-post.md#camera-spatial-antialiasing)) |
| `Tonemap` | `engine.output` (required) | the output operator into the target viewport |
| `Overlay` | `engine.sprites` (host node), ordered producers | after tonemapping: UI, gizmos, debug draw |
| `Composite` | optional final filters | readable display-colour ping-pong after overlays, including 2D-only frames |

Before `Prepare` the pipeline clears HDR colour to opaque black, depth to 1 and
requested normal/motion targets to 0. Scene stages are submitted before the
host's upscale hook. Upscale, post and Tonemap are submitted as a second scene
segment. Camera, model and feature histories commit once after this submission;
Overlay and Composite run in a later segment. A failed host evaluation or scene
encoding discards pending CPU history and resets the next attempt. A late UI
failure leaves the scene committed and may retry presentation from its retained
UI-free display source without evaluating the scene again. Submission does not
mean GPU completion.

`Upscale` and `Tonemap` are single-winner stages: only the **last enabled**
feature in order runs and the others report `superseded`. A tonemapper
registered after the built-ins therefore replaces `engine.output`, and
disabling it per camera falls back to the linear clamp. A few features are also
mutually exclusive across stages; the registry resolves them with the same
`superseded` report. Today the only pair is `engine.rt.reflections`
(winner) over `engine.ssr`: the loser runs nothing and requests no inputs. The
registry keys on the enabled winner; the desktop host only enables
`engine.rt.reflections` when its ray-tracing device exists, so a camera that
authors both still gets screen-space reflections on hardware without ray
tracing ([rendering-ssr.md](rendering-ssr.md#rt-reflections-versus-ssr)).

### Default output (appearance preserved)

`engine.output` writes `clamp(hdr, 0, 1)` into the target; an sRGB target
encodes it. This equals the pre-HDR path, which wrote shader output straight
into the sRGB target; the only difference is `Rgba16Float` quantisation of
intermediate values (relative 2^-11), below one 8-bit sRGB step except at rare
rounding boundaries. All pre-existing pixel tests pass unchanged (see
Verification).

## Feature registration

```rust
pub trait PipelineFeature: Send + Sync + 'static {
    fn descriptor(&self) -> FeatureDescriptor;
    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> { Ok(()) }
    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()>;
}
```

Pipeline functions return `engine_render_pipeline::Result` with the crate's
`thiserror` enum `engine_render_pipeline::Error`. Feature and `HostStages` methods
return `BoxResult<T>` (`Result<T, Box<dyn std::error::Error + Send + Sync>>`), so an
implementation can use `?` on any error type, `anyhow::Error` included. Return an
ad-hoc failure as `Err("message".into())`; `anyhow::bail!` and `anyhow::ensure!` do
not convert. The pipeline names the feature in a failed `prepare`, `encode` or
`encode_overlay` call and the host node in a failed `overlay` or `overlay_batch`
hook; other failures (`begin_presentation_sequence`, `upscale`, `overlay_items`,
`begin_overlay`, ...) pass through unnamed as `Error::External`.

`FeatureDescriptor { name, stage, before, after, enabled_by_default, required,
needs }`:

- **Names** are stable and unique: 1..=64 bytes of `[a-z0-9._-]`, conventionally
  `<domain>.<feature>` (`world.terrain`, `editor.gizmos`). `engine.` is reserved
  for built-ins and engine crates (`FeatureRegistry::register_engine`, used by the
  desktop host's `engine.rt.*` features).
- **Ordering**: stages in the table order; inside a stage a topological sort of
  `before`/`after` with ties broken by registration order. Constraints naming an
  unregistered feature are ignored (optional neighbours); a constraint against a
  feature of another stage, a cycle, a duplicate name or more than 16
  constraints is rejected at registration with the registry unchanged. At most
  256 features.
- **Per-view state**: `FeatureOverrides` (name → bool) per view; `required`
  built-ins ignore `false` (reported `required_override_ignored`). Unknown names
  are reported, not errors.
- **Needs**: `FeatureNeeds { normals, motion, screen_lighting }`; the union over
  running features plus `ViewData.host_needs` decides which prepasses run and
  whether the screen-lighting inputs are allocated.

Registration: `ScenePipeline::register(feature)` or
`add_features(FeatureRegistry)` (prepares each feature on the device first,
then adds all or nothing). Game code inserts a `PipelineFeatures` world
resource before launch; the desktop runner and `render_screenshot` hand it to
the renderer (`GpuRenderer::set_features`). This replaced `NativeRenderPass`:
such passes are now `Overlay`-stage features.

Desktop defaults: before the runtime starts, the windowed runner and
`render_screenshot` call `engine_desktop::install_default_render_features`, which
installs the world (`engine-world-render`: `world.terrain*`, `world.foliage`,
`world.water*`) and physics (`engine-physics-render`: `physics.*`) extraction and
merges their features into `PipelineFeatures`, skipping any group of which the
game registered a feature itself (no duplicate names). They are inert without
matching components, add no prepass, overlay or `needs`, and are disabled per
camera through `Camera3D.render_features`. Headless runs only list them in the
preview status. The UI features (`engine-ui-render`) are not a default.

### FeatureContext

| Member | Meaning |
| --- | --- |
| `gpu`, `encoder` | device/queue and the stage segment's encoder |
| `stage`, `view` (`&ViewData`) | current stage and view |
| `view_bind_group`, `layouts` | `engine::view` group 0 and the shared layouts (in `Shadow` the atlas binding is a 1x1 placeholder) |
| `world` | the extracted ECS world (read only), when the host supplies it |
| `hdr()`, `scene_color()`, `depth()`, `normals()`, `motion()`, `screen_lighting()` | initial HDR target, authoritative current scene HDR target, and other frame textures (see below) |
| `shadow_views()`, `shadow_pass(label, index)` | allocated shared-atlas tiles and a depth-only Load pass (Shadow only; see below) |
| `scene_pass(label)` | render pass over HDR + depth (load/store), scene stages only |
| `opaque_effect_io()` | distinct render-size HDR source/destination; call once and write the full destination (`OpaqueEffects` only) |
| `composite_io()` | final sampled source + distinct destination at output target size/format (Composite only) |
| `post_process_io()` | `(source, destination)`; the destination becomes current (PostProcess) |
| `upscale_io()` | `(render HDR, output-size destination)` (Upscale) |
| `hdr_input()`, `output()`, `output_pass(label)` | Tonemap/Overlay input and target; `output_pass` clears to black and sets the viewport |
| `record_draws(DrawStats)` | adds to the view report |

Output and overlay features receive any target format (`output().format`); build
pipelines per format on first use.

### Ordered overlays and final composition (source checkpoint)

This UI/presentation revision is not yet built or runtime/GPU-validated. The
previous shadow-writer verification remains historical evidence for its commit;
rerun affected checks on the integrated renderer before acceptance.

A `PipelineFeature` may opt into ordered overlays by returning
`Some(Vec<OverlayItem>)` from `overlay_items` and implementing `encode_overlay`.
Hosts have matching optional `HostStages` hooks. Each item supplies an
`OverlayOrderKey { ui, layer, id }` and an opaque token; producers define the
paint IDs rather than deriving order from geometry. Keys and producer-local
tokens must be unique. The sprite host uses its established world/UI, layer,
ID order. UI SDF restores its producer's text slot (`:sNN` -> `:2NN`) for ordering
without changing resource identity.

The pipeline merges ordered items at `engine.sprites` (or the first ordered
source when that node is absent/disabled), dispatching contiguous producer runs.
`OverlayBatch` marks each producer's first/last batch; empty producers finish
once too. Whole-pass extensions retain their normal execution. Constraints
around the combined stream name `engine.sprites`, rather than an individual
interleaved producer. Queue submissions preserve painter order across host and
feature batches.

`Composite` follows every Overlay feature. An active final filter requests
`composite_io`, which returns a sampled source and distinct render destination
with the caller target's full size/format. Per-view scratch is recreated on
size/format changes; inactive filters allocate/encode nothing. Tonemap and UI
write an owned target when needed, then a final full-image blit writes the
caller target. The caller's swapchain needs no sampled or copy-source usage.
sRGB views retain automatic decode/encode; raw formats keep the producer's
numerical encoding contract.

`Presentation::SceneOnly` suppresses both Overlay and Composite for UI-free
scene output. `render_overlay_over(PresentationInput, target, ...)` runs late
presentation in a separate overlay-only state, without advancing scene history.
For a regular 3D view, `retry_view_presentation(view_id, target, world, host)`
reuses the last committed UI-free display source after a late presentation error.
It requires the same target size and format and preserves the scene evaluation ID.
A new scene attempt invalidates this retry route before changing the view's
uniform and light bindings; if that attempt aborts, the older display source
cannot be presented with the newer bindings.
It supports source/target aliasing by sampling the source into scratch first.
`with_presentation_sequence` pins feature data across outputs and releases it on
success/error. Desktop FG pins before scene/NGX work and uses the same late path
for generated and real targets. Only extensions declaring `.replayable()` are
eligible; unknown enabled presentation extensions cause a named FG fallback,
while disabled extensions do not block it.

### Shared shadow writers

A Shadow-stage feature can add geometry to the same atlas sampled by built-in
materials. `ctx.shadow_views()?` returns `ShadowRenderView` entries in
`engine_shadows` order: `index`, submitted `LightList` index (`light_index`),
uploaded light slot (`light_slot`, directional lights first), `light_kind`,
`view_index` (cascade, spot 0 or cube face +X/-X/+Y/-Y/+Z/-Z), atlas `layer`,
`x`, `y`, `size`, and the exact `ShadowView` projection (`view.clip_from_world`,
near/far, cascade split and texel scale). These are per-frame allocations;
features must not cache indices or rectangles across frames.

`ctx.shadow_pass(label, index)?` opens a depth-only Load/Store pass, sets the
tile viewport and scissor, and binds group 0 with the placeholder atlas. The
feature sets its own depth pipeline (target `DEPTH_FORMAT`), other bindings and
caster geometry, transforming positions with that tile's projection. Keep the
helper's viewport/scissor; the pipeline owns atlas allocation and clearing.
Do not sample the real atlas while writing it.

Before the first Shadow-stage feature, the pipeline clears each used layer to
1 exactly once. Built-in and custom passes then load it. Features may order
themselves before or after `engine.shadows` without erasing other casters.
Both APIs reject calls outside Shadow, and the pass rejects unallocated indices.
Disabling `engine.shadows` remains the global shadow master switch: no views are
allocated and receivers are unshadowed. To replace built-in casters, keep that
node enabled and set the relevant meshes' `cast_shadows` to false.

## Per-view data

`ViewData` (CPU): `id: ViewId`, `kind` (`Camera`, `EditorViewport`, `XrEye`,
`Probe`), `world_from_view`, unjittered `clip_from_view`, `jitter` (render
pixels, x right, y down), `render_size`, `output_size`, `time`, `delta_time`,
`ambient`, `features`, `host_needs`, `reset_history`, `post` (HDR post stack) and
`ssr` (`SsrSettings` for `engine.ssr`, validated with the view) and
`decals` (`Vec<Decal>` for `engine.decals`, validated by the pass). Several views per frame
are supported; each `ViewId` keeps its own targets and `ViewHistory` (previous
unjittered view-projection, frame index). The active camera is `ViewId::MAIN`;
XR eyes use `LEFT_EYE`/`RIGHT_EYE`.

### WGSL view contract (`#import engine::view`, group 0)

| Binding | Declaration |
| --- | --- |
| 0 | `var<uniform> engine_view: EngineView` (688 bytes) |
| 1 | `var<storage, read> engine_lights: EngineLightList` |
| 2 | `var<storage, read> engine_shadows: array<EngineShadow>` |
| 3 | `var engine_shadow_atlas: texture_depth_2d_array` |
| 4 | `var<storage, read> engine_clusters: EngineClusterGrid` |
| 5 | `var<storage, read> engine_cluster_lights: array<u32>` |
| 6 | `var engine_shadow_sampler: sampler_comparison` |
| 7-10 | `engine_screen_shadow`, `engine_screen_ao`, `engine_screen_indirect`, `engine_screen_reflection: texture_2d<f32>` ([screen-lighting inputs](#screen-lighting-inputs)) |
| 11 | `var<uniform> engine_sky: EngineSky` (96 bytes; zero without an atmosphere and cloud shadows) |
| 12 | `var engine_sky_volume: texture_3d<f32>` (sky maps and aerial perspective, 1x1x1 placeholder without an atmosphere) |
| 13 | `var engine_sky_sampler: sampler` |
| 14 | `var engine_cloud_shadow_map: texture_2d<f32>` (1x1 placeholder without cloud shadows) |
| 15 | `var engine_decal_material: texture_2d_array<f32>` (two layers: normal and roughness of the decals, 1x1 placeholder unless `engine.decals.material` runs) |
| 16 | `var<uniform> engine_fog: EngineFog` (the fog, its volumes and the clouds in front of blended surfaces, 2960 bytes, zero without them) |
| 17 | `var engine_fog_light: texture_3d<f32>` (froxel grid of the fog, 1x1x1 placeholder until `engine.fog` has filled it) |

Bindings 11-15 are declared by `engine::lighting`, which reads them through
`engine_indirect_lighting`, `engine_decal_surface`
([rendering-decals.md](rendering-decals.md#normal-and-roughness-response)),
`engine_aerial_perspective`
([rendering-atmosphere.md](rendering-atmosphere.md#sky-light-on-surfaces)) and
`engine_light_visibility` ([rendering-clouds.md](rendering-clouds.md#shadows-and-light-shafts)).
Bindings 16 and 17 are declared by `engine::fog`, which `engine::material` imports for
meshes; blended surfaces call `engine_surface_fog`
([rendering-fog.md](rendering-fog.md#other-surfaces)).

`EngineView` fields in order (all `mat4x4<f32>` then `vec4`):
`clip_from_world` (jittered: rasterize with it), `unjittered_clip_from_world`,
`view_from_world`, `world_from_view`, `clip_from_view` (jittered),
`unjittered_clip_from_view`, `view_from_clip` (inverse jittered projection),
`world_from_clip` (inverse jittered view-projection),
`previous_clip_from_world` (previous unjittered; equals current after a reset),
`camera_position` (xyz, w 1), `render_size` (xy px, zw 1/xy), `output_size`,
`jitter` (xy render px, zw clip offset), `ambient` (rgb), `time` (x seconds, y
delta), `counts: vec4<u32>` (x frame index, y light count, z view id). WebGPU
clip space, depth 0 near .. 1 far, not reversed. Helpers:
`engine_light_count()`, `engine_light(i)`, `engine_camera_position()`,
`engine_ambient()`, `engine_clip_from_world()`,
`engine_shadow_visibility(light, world, receive)` (fragment only).

### Frame textures

| Texture | Format | Size | Available |
| --- | --- | --- | --- |
| HDR scene colour | `Rgba16Float` (linear, values > 1 kept) | render | always; attachment, sampled, storage, copy |
| Opaque-effect scratch | `Rgba16Float` | render | lazy, one per view when an opaque effect requests it |
| Depth | `Depth32Float` (0 near .. 1 far) | render | always; sampled after Transparent |
| Normals | `Rgba16Float` (world unit normal, w coverage) | render | after Prepass when a running feature needs normals |
| Motion | `Rg16Float` (current→previous, render px, y down) | render | after Prepass when a feature or the host needs motion |
| Screen-lighting inputs (4) | `Rgba16Float` | render | when a running feature needs `screen_lighting`; 1x1 neutral placeholders otherwise |
| Surface material (3) | `Rgba16Float` (shaded normal + roughness, F0 + coverage, fallback specular) | render | written in the OpaqueEffects stage (after Opaque and Sky, before `engine.ssr`) while `engine.ssr` runs in the view, so valid from `engine.ssr` onward; freed when it stops ([rendering-ssr.md](rendering-ssr.md#surface-material-the-producer)) |
| Decal material | `Rgba16Float`, 2 layers (decal normal + weight, roughness + weight) | render | internal; while `engine.decals.material` runs, a 1x1 placeholder otherwise |
| Post targets / upscaled | `Rgba16Float` | output | PostProcess / Upscale |

Built-in prepasses use engine transforms: custom vertex displacement is not
replayed in normal, motion or shadow passes. Motion is opaque-only.

### Screen-lighting inputs

Four render-size `Rgba16Float` textures (`ScreenLighting`, usage attachment, sampled,
storage and copy) that Prepass features write and `engine::lighting` reads in the
Opaque and Transparent stages. They are cleared every frame to
`SCREEN_LIGHTING_DEFAULTS`, the values that leave lighting unchanged:

| Texture | Binding | Cleared | Meaning |
| --- | --- | --- | --- |
| `shadow` | 7 | (1, 0, 0, 0) | x: visibility of the first directional light; y = 1: x replaces its shadow-map visibility, y = 0: x multiplies it |
| `ambient_occlusion` | 8 | (1, 0, 0, 0) | x: multiplier of the diffuse ambient / indirect term |
| `indirect` | 9 | (0, 0, 0, 0) | rgb: incident diffuse radiance (irradiance / pi) replacing the constant ambient where a >= 0.5 |
| `reflection` | 10 | (0, 0, 0, -1) | rgb: specular radiance along the mirror direction where a >= 0; a: roughness cutoff |

A writer uses storage writes or copies in the Prepass stage and must not bind the view
group in the same pass. `engine_direct_lighting` applies `shadow` to light 0 when it is
directional (`engine_light_contribution_screen`), and `engine_indirect_lighting(surface,
v, frag)` returns the ambient / indirect term (constant ambient, sky light, AO, GI, reflections
blended by Fresnel and roughness); `lit.wgsl` uses both. With no feature needing them the
bindings hold 1x1 placeholders with the cleared values and the lit result is unchanged.
The material contract allows these bindings (group 0, 7..=10), the sky's (11..=14),
the decal material (15) and the fog's (16..=17).

### Light list and clusters

Header `counts: vec4<u32>` (x = light count, y = directional count; directional
lights come first) then `array<EngineLight>` (80 bytes each). `EngineShadow`
is 128 bytes. Bindings 4-6 carry the clustered light grid built by the
`engine.lights.clusters` Prepare-stage node. The authoritative field tables,
cluster layout and the material lighting functions
(`engine_direct_lighting`, `engine_light_contribution`, ...) are in
[lights and shadows](rendering-lights.md#wgsl-contract). When `engine.shadows`
is disabled every `shadow_index` is uploaded as -1.

## Instanced draws

`InstanceBatcher<T: Pod>`: `push(mesh, material_key, instance)`, then
`finish(device, queue, Grouping)` groups instances (`ByKey`: every instance of
the same mesh and material key in one batch, first-use order; `Consecutive`:
only neighbours, keeping submission order) and uploads one buffer (usage
`VERTEX | STORAGE`); `draw(pass, vertex_slot, bind)` issues one instanced call
per batch with `first_instance`, so the buffer works as a per-instance vertex
buffer or as `array<T>` indexed by `instance_index`.

The built-in mesh path batches identical mesh + material (shader, textures and
material values) opaque draws into one call; transparent draws merge only
consecutive identical draws after back-to-front sorting. Per-instance data is
`EngineInstance` (208 bytes, `engine::mesh`, group 3 binding 0):
`world_from_local`, `normal_from_local` (inverse transpose),
`previous_world_from_local` (by stable draw id; equal after a reset or for new
draws), `params: vec4<u32>` (x: FNV-1a hash of the draw id for picking;
yzw: the built-in lit shader's lightmap binding: `y` bit 0 enabled and bit 1 add, `z`/`w` atlas scale and
offset as `pack2x16unorm`; zero when unbound. Custom materials must not repurpose them, and the Hi-Z
compaction copy moves the whole record).

## WGSL composition

`ShaderComposer::compose(source)` replaces lines `#import a::b` (optional `;`)
with module sources, recursively, each module once per shader, rejecting
unknown modules, cycles and nesting deeper than 16. Engine modules:
`engine::view`, `engine::mesh`, `engine::material`, `engine::fullscreen`.
Features add theirs with `register_module("world::terrain_common", src)`
(names `a::b`, lowercase; `engine::` reserved) and import them, so feature code
lives in separate `.wgsl` files. `validate_wgsl` runs naga validation.

## Material shader contract

A material is WGSL that `#import engine::material` and defines
`@vertex fn vs_main` and `@fragment fn fs_main` writing one `vec4<f32>` (linear
HDR colour, alpha for blending). It declares **no bindings**: any
`@group/@binding` not provided by `engine::material` fails with
`unsupported material binding (group g, binding b)`. Available to the shader:

- `EngineVertex` input: `@location(0) position: vec3`, `1 uv: vec2`,
  `2 color: vec4`, `3 normal: vec3` (zero when the mesh has no normals); a second UV
  set exists only as the optional slot-1 `@location(4)` stream of lightmapped
  built-in draws, which custom materials cannot read;
  `@builtin(instance_index)` selects the instance.
- `engine_world_from_local(i)`, `engine_normal_from_local(i)`,
  `engine_previous_world_from_local(i)`, `engine_clip_from_world()`,
  `engine_camera_position()`, `engine_ambient()`, `engine_light_count()`,
  `engine_light(i)`, `engine_shadow_visibility(light, world, receive)`, the
  `ENGINE_LIGHT_*` kinds.
- Group 1: `image` (base colour, sRGB view), `image_sampler` (nearest, clamp),
  `metallic_roughness_map` and `normal_map` (linear views; white when absent).
- Group 2: `material: EngineMaterial { tint, options }` (options: x unlit,
  y metallic, z roughness, w receive shadows) and `maps: vec4` (x normal map
  present, y normal scale, z metallic-roughness map present). Mesh uniforms
  append three vec4s (`scatter`, `scatter_tint`, `slab`) for
  [subsurface scattering](rendering-subsurface.md). The mesh material binding
  is 80 bytes. Sprite uniforms keep the original two vec4s.

The same source runs on 2D sprites with a `MeshMaterial`: it is composed against
the sprite implementation of `engine::material` (one per-draw clip-from-world
uniform at group 0 binding 0, identity model, no lights, visibility 1). Code
that uses only the functions above runs on both; code that reads
`engine_view`/`engine_instances` directly is 3D-only. `LIT_WGSL` is the
built-in metallic-roughness material and a reference implementation. The
material-graph compiler should emit this form.

## Device feature composition

```rust
let mut requirements = GpuRequirements::default();
requirements.request(
    DeviceFeatureRequest::new("engine-render-rt")
        .require(rt.features)                // fails device creation if missing
        .prefer(wgpu::Features::TIMESTAMP_QUERY) // enabled when supported
        .with_limits(limits)                 // merged with or_better_values_from
        .with_experimental(rt.experimental), // the requesting crate's token
)?;
```

`GpuRequirements` (a world resource and `WgpuOptions::requirements`) composes
every request against the adapter (`compose(features, limits) ->
ComposedDevice { features, limits, experimental, report }`); required features
or limits the adapter lacks fail with the requester's name; experimental
features need an enabled `wgpu::ExperimentalFeatures` token from the requesting
crate (this code creates none and contains no `unsafe`).
`ComposedDevice::descriptor(label)` carries `experimental_features`.
`GpuContext::feature_report()` returns a `DeviceFeatureReport` with each
requester's `enabled` and `unavailable` features. DLSS devices
(`request_upscaler_gpu`) are created from the composed descriptor plus NGX's
Vulkan extensions and adopted with the same report.
`GpuContext::on_device_lost(listener)` forwards device loss to subsystems such
as `RtDevice`; the adapter and queue stay public for `RtDevice::new`.

### External devices (OpenXR)

`GpuContext::compose_device(&options, &adapter)` gives the descriptor to create
with; a caller that builds its Vulkan instance/device through
`XR_KHR_vulkan_enable2` wraps them with wgpu-hal's `from_raw` constructors in
its own crate (the only `unsafe`), then calls the safe
`GpuContext::adopt(instance, adapter, device, queue, &requirements)`, which
verifies every required feature/limit on the device and reports optional ones.

### XR eye targets

`GpuRenderer::render_eyes(frame, &[EyeTarget { view, world_from_view,
clip_from_view, target, format, size }], world)` renders the frame's 3D scene
once per eye into externally owned textures (for example OpenXR swapchain
images) with caller-supplied view and projection (asymmetric frusta allowed),
each eye with its own history and targets. 2D sprites are not drawn into eyes;
overlay features run. Eye views do not change the main camera status.

## Texture streams (video)

`TextureStreams` (engine-project world resource) holds named streams that
materials and sprites reference as `stream:<name>`:

- **CPU upload** — `create_cpu(name, w, h)`, then `upload_rgba(name, pixels)`
  per frame; the renderer writes each new revision into one persistent texture.
- **External** — `create_external(name, w, h)`; the caller writes into
  `GpuRenderer::stream_texture(name, size)` (a renderable `Rgba8UnormSrgb`
  `GpuTexture`) with copies, `queue.write_texture` or render passes, and may
  `mark_written` for bookkeeping.

`MeshMaterial.texture = "stream:<name>"` is validated by name (1..=64 bytes of
`[A-Za-z0-9_.-]`), not as a catalog asset; an unknown stream fails extraction
with `render.texture_stream.unknown`. `SpriteRenderer.texture` takes the same
reference; a sprite of an unknown stream is not drawn ([video.md](video.md#video-on-2d-sprites)).
Extraction records each sampled stream in
`SceneRenderFrame.streams`. 3D materials sample the stream texture directly;
sprites sample it through the sprite cache (a new CPU frame is written into the
stream's sprite texture, and external streams are copied into theirs before the
sprites draw). At most 64 streams, 8192 px edges.

## Host integration

- **Native frames**: the active camera renders as `ViewId::MAIN` at the 3D
  viewport (2D camera fit) size, output into that viewport; sprites follow as
  the `engine.sprites` node (with `preserve_color`). Frames without a 3D camera
  draw sprites directly, through `render_overlay_only` when overlay features
  exist.
- **DLSS Super Resolution** consumes the HDR colour: the view renders at the
  NGX render size with Halton jitter and `host_needs.motion`; the host upscale
  hook copies HDR colour into the NGX colour input, exports depth
  (`DepthExport`, `Depth32Float` → `R32Float`) and copies motion, evaluates and
  returns the display-size output, which then goes through PostProcess,
  Tonemap and Overlay. A failed evaluation aborts the view and the frame is
  re-rendered natively with the reason recorded.
- **Native temporal resolve** (`Camera3D.upscaler.mode = native_temporal`): the
  host supplies the Halton jitter (`engine_render_pipeline::jitter`), the view
  renders at the preset's render size with `host_needs.motion`, and
  `effects.temporal_resolve` (an `Upscale`-stage owned feature, enabled only by
  the host) supersedes `engine.upscale`. History commits in `finish_scene`,
  discards in `reset_history` (cuts, resize, aborted attempts) and releases in
  `forget_view`; the host releases it on every non-temporal draw. See
  [rendering-temporal.md](rendering-temporal.md).
- **DLSS Frame Generation**: render the scene with Overlay/Composite suppressed;
  export depth/motion; feed UI-free SDR or linear HDR colour to NGX without a separate
  HUD-less input. Then late-compose the same ordered UI/final-filter snapshot
  on each generated and real output. Non-replayable enabled extensions still
  cause a named fallback. See [HDR presentation](rendering-hdr-output.md#frame-generation)
  for the linear transport range.
- Without the NGX SDK at build time the DLSS paths compile but cannot run and
  report the build reason (this machine has no SDK; see Verification).

## Render thread

When a game [opts in](decisions/render-pipelining.md#how-a-game-opts-in), the windowed runner
presents on a thread of its own, `engine render`, while the main thread already simulates the
next redraw (the project's `threading.render_thread`, which its host passes on as
`RunOptions::pipelined`; off by default on every platform; `ENGINE_PIPELINED=0` or `1` overrides
it). The reasons and the alternatives are in the
[decision record](decisions/render-pipelining.md).

```text
main    | input, tick 1 update | WAIT | extract 1 | tick 1 rest | ticks 2..n | scene | send |
render  | present K ................. | idle                                         | present K+1
```

- The render thread builds, owns and drops the `GpuRenderer`, the swapchain and the NGX context.
  The main thread keeps winit, the input, the `Runtime` and the window, and creates the
  replacement of a lost surface.
- One packet is in flight: the `SceneRenderFrame`, the last tick's `RenderJob`, one
  `ParticleFrame` per tick, and the window size. It moves to the render thread and only the job,
  the result and the renderer's statuses come back, at the sync point: after the first tick's
  update, before its extraction. No state is shared, so a presentation never sees the next
  frame's data. The exception by design is `UiGpuQueue`, which is written only between the sync
  point and the send. State a render feature shares with the simulation in another way must keep
  to the same window.
- The simulation is the same with and without the thread. The statuses reach it one presented
  frame later, and so do a stop request, a Render stage error or a presentation error, which end
  the run there.
- A press reaches the screen at most one presented frame later than in place, and only when
  presentation is the bottleneck.
- Render features run on the render thread. The Render stage runs there for the last tick of a
  redraw, and on the main thread for the earlier ones and while nothing can be shown. So a
  resource that is bound to one thread (`insert_non_send_resource`) must not be in the render
  world.
- A render thread that does not answer within 30 s ends the run with
  `RenderThreadError::Timeout`; a panic there ends it with `RenderThreadError::Panicked`.

Headless runs, screenshots and editor play present in place or not at all: they never start the
thread. The launcher of editor play and hot reload sets `ENGINE_PIPELINED=0` for the game it
starts, whatever its own environment says; `engine run` leaves the variable and the project's
setting alone. A Shutdown system may release state that a render feature shares: it runs after the last
presentation came back, unless that one timed out. A host of its own drives the split tick with
`Runtime::tick_update`, `Runtime::frame_boundary`, `Runtime::tick_extract` and
`Runtime::finish_render`.

## Authored data, status and MCP

`Camera3D.render_features` (object, at most 64 entries, names
`[a-z0-9._-]{1,64}`, boolean values) sets per-camera overrides; `component_set`
edits it and the schema documents it. The host writes
`RenderPipelineControl.status: RenderPipelineStatus` after each frame:
`state` (`not_rendered`/`rendered`), `overrides`, `features` in execution order
(`name`, `stage`, `enabled`, `source`, `activity`: `ran`, `idle`, `disabled`,
`superseded`, `replaced_by_host`), `unknown_overrides`, `draws`, `draw_calls`,
`instances`. Headless runs publish the resolved built-in + registered feature
list with `not_rendered`. `RuntimeSnapshot.render_pipeline`,
`project_run_headless` and `render_screenshot` report it (64 KiB telemetry
bound).

## Adding a feature from another crate

```rust
use engine_render_pipeline::*;

struct TerrainFeature { pipeline: Option<wgpu::RenderPipeline> }

impl PipelineFeature for TerrainFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new("world.terrain", Stage::Opaque).after(names::OPAQUE)
    }
    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        // Shader: "#import engine::view" then engine_view.clip_from_world ...
        let source = setup.composer.compose(include_str!("terrain.wgsl"))?;
        let module = setup.gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("terrain"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        // Pipeline layout starts with setup.layouts.view (group 0); colour
        // target HDR_FORMAT, depth DEPTH_FORMAT with LessEqual.
        self.pipeline = Some(build_pipeline(setup, &module));
        Ok(())
    }
    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let mut pass = ctx.scene_pass("terrain")?;
        pass.set_pipeline(self.pipeline.as_ref().unwrap());
        pass.set_bind_group(0, ctx.view_bind_group, &[]);
        // ... draw, or use an InstanceBatcher for instanced patches
        Ok(())
    }
}

// Game configuration (before the runner starts):
let mut features = PipelineFeatures::default();
features.register(TerrainFeature { pipeline: None })?;
app.world_mut().insert_resource(features);
```

`crates/engine-render-pipeline/tests/gpu_pipeline.rs` contains complete
opaque-stage (instanced quads) and post-process features written this way, and
`examples/native-extension` an overlay feature reading a game component.

## Verification

Commands (GPU tests on the RTX 5080, Vulkan, `--test-threads=1`):

- `cargo test -p engine-render-pipeline` (unit: ordering, overrides, view
  matrices and history, light layout, composer, material contract, grouping,
  f16 decoding) and `-- --ignored`: an external opaque feature instance-draws 8
  quads in one call depth-tested against a scene mesh (occluded quads read red,
  visible ones green, 9 instances / 2 calls); two post features keep 4.0 and
  4.5 in the `Rgba16Float` target in constraint order; per-view disabling;
  two eye views with measured parallax; optional device features reported
  exactly as the adapter supports them and external-device adoption; motion
  vectors (opposite to object motion, within 1 px) and normals on request.
- Shared shadow writers (2026-10-26): the package's 42 unit tests and the
  `gpu_lights` / `gpu_pipeline` suites (17 real GPU tests) pass on Vulkan /
  RTX 5080. External and built-in casters preserve each other's shadows in
  both feature orders. Readback covers nine distinct tiles on three atlas
  layers, directional cascade/point-face/spot metadata, stale-depth clearing,
  the global disabled master leaving atlas depth untouched, and invalid-index
  / wrong-stage rejection.
- `cargo test -p engine-desktop --test render_features -- --ignored`: an
  authored `Camera3D.render_features` edit (through the `component_set` edit
  operation) removes the mesh from the image and the status reports it;
  CPU and external texture streams change material and sprite pixels across
  frames without texture re-uploads; XR eyes with asymmetric projections show
  the expected disparity (2.05 px).
- Existing `engine-desktop` GPU tests (`scene3d`, `gpu_pixels`, `upscaler`,
  `frame_generation`, `backend_parity`) pass unchanged in their assertions.
- `engine-render-wgpu` unit tests cover request merging, experimental tokens,
  limits and external-device verification.

DLSS SR/FG on HDR input could not be executed here: the NGX SDK
(`NGX_SDK_DIR`) is not installed, so `--features dlss` builds compile the
integration and requests fall back with the build reason.

## Limits and deferred work

- Lights and shadows: see [rendering-lights.md](rendering-lights.md#limits).
- Screen-lighting inputs carry one directional light's visibility (light 0) and
  one reflection layer; transparent surfaces read the opaque surface's texels.
- Prepasses and shadows ignore custom vertex displacement; transparent meshes
  write no motion or depth.
- The default output is a linear clamp. Tonemapping, exposure and the other
  HDR effects are opt-in per view through `ViewData::post`
  ([rendering-post.md](rendering-post.md)).
- Screen-space reflections cover built-in lit materials only, trace the opaque
  scene once per frame without history, and yield to `engine.rt.reflections`
  when ray tracing can actually run ([rendering-ssr.md](rendering-ssr.md#limits)).
- `ViewData::linear_output` makes the output and tonemap stages write unclamped
  display-linear colour for `HdrOutputPass`, the HDR display output transform
  (scRGB or PQ, paper white, peak roll-off); off by default
  ([rendering-hdr-output.md](rendering-hdr-output.md)).
- Presentation extensions must declare replay support to accompany DLSS frame
  generation; hardware validation of the revised late-UI integration is pending.
- No automatic multi-camera rendering: hosts render additional views
  explicitly (`render_view` per `ViewId`, `render_eyes`).
- 2D sprites are composed after the 3D output and no longer depth-test against
  3D geometry (previously only the DLSS path behaved this way).

## Native and authored per-view environment and probe materials

`ScenePipeline::set_indirect(ViewId, Option<Arc<IndirectScene>>)` configures native
IBL/probes independently per view; None retains the legacy ambient/screen path.
The optional material variant uses existing groups 1/2 with two cubemaps, a BRDF
LUT/sampler and a validated 448-byte dynamic indirect uniform. Groups 0/3 and the
208-byte instance ABI remain unchanged. Legacy feature material layouts and sprite
bindings remain available. The built-in material and graph template call
`engine_material_indirect_lighting`; custom shaders using the older generic helper
remain ambient/screen-only. Authored project loading and the desktop per-view
cache hook are exercised by real-adapter HDR tests through `GpuRenderer`,
including probe selection, SH rotation, view isolation and floating-origin
rebasing. Supplied lightmaps are consumed by the built-in lit shader through an
optional second UV vertex stream (`GpuMesh::from_engine_vertices_with_uv2`, slot 1)
and a per-instance atlas binding stored in the reserved `EngineInstance.params.yzw`
words, so the 208-byte instance ABI, Hi-Z compaction and custom material ABI are
unchanged; the native material layout gains one lightmap texture (`1/8`). Maps are
baked offline ([Baking lightmaps](rendering-lightmaps.md)); custom shaders, sprites and World materials are not lightmapped;
see [indirect lighting](rendering-indirect.md) for limits, precedence and lifecycle.
