# Decision: lightmap baker

Status: implemented (node `render-lightmap-baker`), 2026-12-23. The maps are RGB9E5 since node
`lightmap-compact-storage` ([Map format](#map-format)); the context below describes the state before it. The baker, its command line and its MCP
tools exist; the guide is [Baking lightmaps](../rendering-lightmaps.md). Source references are to
`train/v0.7.0` at `a874d6d6d`. No code was written or run for this record: figures marked
*estimate* or *target* are not measurements.

## Context

The renderer consumes lightmaps and nothing produces them.

- **Format.** An `indirect` asset (descriptor version 1) lists up to 8 lightmaps, each a raw
  little-endian RGB32F file, top row first, at most 2048 per edge
  (`crates/engine-project-core/src/indirect.rs:24-25`, `:118-123`, `:347-390`). A texel is
  incident diffuse radiance, irradiance / pi, **with camera exposure already applied**
  (`indirect.rs:42-50`, `docs/rendering-indirect.md:172-175`).
- **Budget.** 128 MiB decoded **over all indirect assets of a project**, not per scene
  (`indirect.rs:188-193`). At 12 bytes per texel that is about 11.1 M texels: ten 1024 x 1024
  maps or two 2048 x 2048 maps, never eight 2048 maps.
- **Binding.** `MeshLightmap` holds index, atlas scale and offset, and `Replace` or `Add`
  (`rendering3d/mesh.rs:98-141`). It is packed into reserved words of the 208-byte instance
  (`engine-render-pipeline/src/wgsl/mesh.wgsl:19-24`, `:45-49`). `scale` and `offset` have
  16-bit steps, at most 0.03 texel at 2048.
- **Shading.** `Replace` drops the probe, sky and ambient diffuse; `Add` keeps it. The baked term is
  `albedo * (1 - metallic) * texel * (1 - F)`; specular is unchanged
  (`indirect/material.wgsl:49-81`). Direct light is always computed in real time, separately
  (`wgsl/lit.wgsl:56-58`). A screen or ray-traced GI result replaces the diffuse term, baked or not.
- **No free texture slot.** The indirect material needs 16 sampled textures, wgpu's default
  limit (`indirect/scene.rs:217`, `docs/rendering-indirect.md:308-310`).
- **UV2.** glTF `TEXCOORD_1` becomes `Mesh::uv2` only if every vertex has it
  (`model_import/generate.rs:222-228`); the mesh loader checks count and finiteness but neither range
  nor overlap (`content/loaders.rs:49-52`). Every `MeshLods` level needs UV2
  (`engine-project/src/runtime/retained.rs:522-527`). Custom shaders and meshes without UV2 are
  extraction errors (`runtime/render3d.rs:522-563`).
- **Lights.** Directional, point, spot and rectangle, in photometric units times
  `Camera3D.lighting.exposure`, with a windowed falloff (`docs/rendering-lights.md:39-63`).
  Materials have no emissive field; unlit meshes emit their colour, as the RT scene already
  assumes (`engine-desktop/src/renderer/rt/sync.rs:99-103`). glTF emissive survives only in the
  model document (`model_import/generate.rs:83`).
- **Reusable code.** `engine-acoustics` has a deterministic SAH BVH builder
  (`src/bvh.rs:1-18`, private: `lib.rs:24`), PCG streams and cosine sampling (`src/rng.rs`) and
  a scoped-thread CPU tracer (`src/trace_cpu.rs:168`). `engine-render-rt` has a reference
  path tracer (`src/pathtrace.rs`, `shaders/path_trace.wgsl:34-72`), but it needs a ray-query
  device and handles only sky, emission and flat albedo. The compute BVH of
  `engine-acoustics-gpu` is an acoustic kernel.
- **Constraints.** CI has no GPU and runs `cargo test --workspace --locked` on Windows and
  Linux (`.github/workflows/ci.yml:180`, `:399`). `[workspace.lints]` forbids unsafe code.
  `deny.toml:27-46` allows permissive licences and MPL, not GPL or LGPL.

## Requirements

Produce today's format with no shader, instance or texture-slot change; run without a GPU;
give the same bytes for the same inputs on one platform; never double count light; treat
project files as untrusted; leave the project unchanged on failure or cancel; and keep the stated error
against an independent reference.

## Decisions

### 1. Home

| Option | Assessment |
| --- | --- |
| **A. New library `engine-lightmap`, project binding in `engine-tooling` (chosen)** | Pure CPU library, unit tests link almost nothing. The binding reaches CLI, MCP and the editor host, and may use the atmosphere model of `engine-render-pipeline`. Games do not compile it, because they build `engine-tooling` without its `lightmap` feature (below). |
| B. Everything in `engine-tooling` | One crate fewer, but every solver test links desktop, editor and MCP. |
| C. Library plus binding in `engine-project` (the `acoustics::bake_scene` precedent, `acoustics/analysis.rs:482`) | Simple for the editor, but every game compiles an offline tool. Acoustics is there because the runtime also uses it. |
| D. In a render crate | Makes a CPU tool depend on wgpu. |

Dependencies: `engine-lightmap` -> `engine-bvh`, `glam`, `thiserror`. New crate `engine-bvh`
takes `bvh.rs`, `rng.rs`, `math.rs` (`Affine3`, `Aabb`, ray tests) and the 32-byte
`BvhNode` out of `engine-acoustics`, which re-exports them at the old paths.
`engine-tooling` -> `engine-lightmap`, `engine-render-pipeline`, `blake3`, `fs2` and `thiserror`, all already in the lock
file, and `engine-render-rt` for tests. `lightmap-core` adds them all. The only new
third-party dependency is the optional `uvunwrap` of `lightmap-unwrap` (Decision 3), and there is no
`engine-project-*` layer change.

**Games link `engine-tooling`.** The generated package of every game depends on it for
`runtime_entry::run`, so an unconditional dependency would compile the baker into each Play and
package build. `engine-lightmap` is therefore optional, behind the feature `lightmap`, which is on by
default. `generated_manifest` (`engine-tooling/src/compiler/workspace.rs`) sets `default-features = false`.
Consequences for the later nodes:

- `engine_tooling::lightmap` exists only with the feature. Code outside that module that uses it (the
  CLI command, the MCP provider, the `project package` warning, the editor job) needs `#[cfg(feature = "lightmap")]`, and
  `engine-tooling` must build with `--no-default-features`.
- An integration test that uses it starts with `#![cfg(feature = "lightmap")]`, so the file that a node
  owns is enough and `Cargo.toml` needs no entry. This check fails if a test omits it:
  `cargo check -p engine-tooling --tests --no-default-features --locked`.
- `engine-bvh` is not behind the feature: games compile it through `engine-acoustics`.

Rejected for the BVH: a copy (two builders to fix), and a dependency on `engine-acoustics`
(its `bvh` is private and it brings `engine-audio`).

### 2. CPU bake

| Option | Assessment |
| --- | --- |
| **CPU (chosen)** | Runs and is tested in CI, reuses the BVH, deterministic, reads textures and all four light types. Slower. |
| GPU with ray queries | `engine-render-rt` would need textures, local lights and a texel-space kernel, and would make optional hardware mandatory. |
| GPU with a compute BVH | Portable, but a second integrator with parity tests that CI cannot run. |

*Estimate:* 1 M covered texels, 256 samples, 4 bounces and one light sample per bounce are about
2 G rays; at 2-4 M rays/s per core, 20-45 s on 24 cores and up to about 8 min for a full
budget, in a release build. The trace node records the real figure. **Revisit** a compute-BVH accelerator, with the CPU
as oracle, if a real scene at `final` quality takes over 10 minutes on the owner's machine.

Determinism: each receiver has a seed derived from the entity ID; streams are
`job_seed(receiver, texel)` then `ray_state(seed, sample)` (`rng.rs:44`, `:53`), so tile order
and thread count do not matter. Results are byte identical on one build and platform. Across
platforms `sin` and `cos` may differ in the last bit, so cross-platform tests use tolerances.

### 3. UV2, packing, instances, LODs

- **Author-supplied UV2 first.** Baking never edits a mesh. A static receiver without UV2 is
  an error that lists the meshes. UV2 outside 0..1, zero-area charts and overlaps (two
  non-adjacent triangles own one texel centre) are errors.
- **Generated unwrap second, optional and explicit** (`lightmap-unwrap`): the command `engine project unwrap-uv2` writes
  a *new* mesh asset, because an unwrap duplicates seam vertices. Candidates:

| Candidate | Licence, state (crates.io, 2026-12-23) | Verdict |
| --- | --- | --- |
| [`uvunwrap`](https://crates.io/crates/uvunwrap) 0.3.0 | MIT; pure Rust; no mandatory dependency; documents deterministic output; first published 2026-10-18, one publisher | **Approved by the owner on 2026-12-23** after a review of its whole source, pinned to `=0.3.0`, with `default-features = false`, in `engine-tooling` only, under the conditions below |
| [`xatlas-rs-v2`](https://crates.io/crates/xatlas-rs-v2) 0.1.4 | C++ FFI fork of an unmaintained wrapper; licence not confirmed | Rejected: C++ build and FFI on untrusted meshes |
| [`viewport-lib-lightbake`](https://crates.io/crates/viewport-lib-lightbake) 0.3.0 | GPL-3.0-only | Rejected by `deny.toml` |
| In-house normal-cone charts with planar projection | None | Fallback, about 800 lines (*estimate*), weaker on curved meshes |

  The review found no unsafe code, build script, macro, or access to files, network, processes, environment or clock.
  Without its default features the crate has no dependencies, uses one thread and does not call the platform's math
  library. Its conditions, and how `engine-tooling/src/lightmap/unwrap.rs` meets them:

| Condition | Implementation |
| --- | --- |
| The overlap check takes far more than linear time and memory on slivers that share a point (1,000, 4,000 and 10,000 triangles: 0.06, 0.94 and 10.4 s), and cannot be interrupted. So a limit on triangles, and no use in the runtime, the editor or MCP | At most 200,000 triangles, and at most 4096 around one point, checked before the unwrap. Only the command line calls it. The dependency is behind the feature `lightmap`, so games do not compile it |
| Chart splitting recurses, in the worst case once per triangle | A thread with 256 MiB of stack. A panic there is `lightmap.internal` |
| Triangles thinner than about a millionth of the mesh's diagonal get no UV area | They collapse onto a point of a chart that they touch, which `plan` accepts, and are counted. One that touches no chart is refused with `lightmap.unwrap.degenerate` and the number of them |
| Several pages, or a cropped page whose UVs are divided by different width and height, would not fit one region | A fixed density on one page that grows. Any other number of pages is an error. UVs are scaled to the longer side |

- **The result is checked** as the baker will read it: the bytes of the new file are parsed again and laid out by `plan`
  at region edges from 64 to 2000 texels, because overlaps are counted at texel centres.
- **Density of the unwrap:** 8 texels per metre, as in the `final` preset, so that charts are 4 texels apart in the bake. The
  automatic density of `uvunwrap` on a 1024 page would leave a fraction of a texel between the charts of a small object.
  The density is lowered for surfaces over 128 m x 128 m and raised under 0.5 m x 0.5 m.
- **Publishing** uses the lock and the undo list of Decision 5: first the mesh, beside its source, then the manifest. The lock is taken
  after the unwrap, and a manifest or source that changed meanwhile is `lightmap.conflict`. A crash between the two
  writes leaves an unlisted mesh, which the next identical run adopts.
- **Not carried over:** the mesh format holds no submeshes, materials, skin or morph data. Fields that the loader would ignore
  are refused.

- **Packing:** in-house deterministic skyline packer, no rotation, sorted by height, width,
  then entity ID. Regions start on whole texels. Default 1024 edge, allowed 64..=2048,
  at most 8 maps. A map is trimmed to the texels it uses.
- **Padding:** 2 texels around each region, filled by dilation (bilinear filtering needs 1; there are no mips).
  Dilation also fills uncovered texels inside a region. The author owns the gap between charts; a gap under
  2 texels at the chosen density is a warning.
- **Density:** `ceil(sqrt(world area / UV area) * texels_per_metre * entity multiplier)`,
  minimum 4 texels. Default 8 texels/m, draft preset 2. If the set does not fit, the bake
  stops and reports the largest density that does.
- **Instances** sharing a mesh each get a region: their light differs, and the binding supports it.
- **LODs** share the region. Level 0 is baked and is the only level traced. Coarser levels must
  have UV2; a vertex whose UV2 maps to a level-0 point farther than 5% of the bounds away is a warning.

### 4. Bake content

New component, opt-in, on meshes and on lights. Nothing without it enters a bake, so nothing
dynamic is baked by accident. The declaration is under [Interfaces](#interfaces-between-nodes).

| Light | In the map | In real time |
| --- | --- | --- |
| Static light, direct | no | yes, with shadows and specular |
| Static light, after 1..n diffuse bounces | yes | no |
| Sky: the asset's global environment, else the camera's constant ambient plus the sky of its atmosphere | yes, with occlusion, direct and bounced | specular only |
| Unlit static meshes | yes, direct and bounced | they show their own colour |
| Lights without the component | no | direct only |
| Local probes | no | specular on lightmapped meshes, both terms elsewhere |

- **No double counting.** Direct light is only real time and the other terms are only baked, because
  bindings use `Replace`. In the integrator, lights count only by next-event estimation, and sky and
  emission only by rays that reach them.
- **`sky: realtime`** leaves the sky out and writes `Add` bindings, for scenes whose sky changes. `Add`
  also keeps the diffuse of local probes (`indirect/material.wgsl:59-71`), and a captured probe already
  holds bounced light. The first version therefore refuses `realtime` when the target asset has a
  local probe (`lightmap.sky.probes`).
- **Direct light stays dynamic** because the runtime cannot skip a light for one draw. Fully
  baked lights are the optional node `lightmap-baked-lights`.
- **Bounces.** `bounces = n` (default 4, 1..=16) is the largest number of diffuse reflections between a
  source and the receiver. Lights are sampled at hits 1..=n. Sky and emission are collected
  by rays 1..=n+1, so with zero to n reflections. No Russian roulette, so the cost is bounded.
- **Bounce material.** Lambertian, `base colour * (1 - metallic)`, both faces reflecting. Base colour is
  `texture * vertex colour * tint`, with the texture sRGB decoded; the material's texture wins over the
  renderer's (`retained.rs:454`). Metallic is the factor times the **linear blue channel** of the
  metallic-roughness texture (`wgsl/lit.wgsl:48-51`). Texture lookups are nearest and clamped, as in the
  renderer (`builtin/mesh/pipelines.rs:376-381`). Specular bounces are omitted, which matches the model of the reference path tracer.
- **Light model.** The runtime's range window, spot smoothstep and rectangle luminance. Up to 4 lights are
  all sampled at each hit, more by weighted choice of one.
- **Shadows of lights follow the light's own flag.** A light with `shadows.enabled: false` is not
  occluded in the bake either, and the bake warns with the list of such lights. The visible direct light of
  that light passes through walls, and the bounce should come from the surfaces the player sees lit.
  Always occluding it would be physically right, but it would leave a brightly lit wall that reflects nothing.
  Rays between surfaces, to the sky and to emitters are always occluded. The flag defaults to off
  (`docs/rendering-lights.md:80-82`), so the warning matters: for a physically right result, turn shadows on.
- **Occluders.** Transparent meshes are ignored, like in the RT scene (`rt/sync.rs:66-68`). Meshes with
  `cast_shadows: false` do not block rays to lights. Custom-shader meshes occlude and bounce but cannot receive.
- **Which side is baked.** One map serves both faces, but light arrives from one side. The renderer flips the
  normal to the viewed side (`wgsl/lit.wgsl:29-30`) and never culls (`pipelines.rs:79`, `:125`), so an
  outward-wound plane room looks right from inside although its normals point out. `LightmapStatic.side`
  chooses `front` (default: the authored normal's side, or the winding side without normals) or `back`. An
  entirely black region gives a warning that names this field.
- **Texels inside solids.** Hitting a back face proves nothing by itself, since open planes are legal. Only
  *solid* instances count: closed (after welding positions, every edge joins two triangles with
  opposite direction) with a positive signed volume, taken times the sign of the transform's determinant. A texel is
  invalid when over half of its first rays hit such an instance from inside, as under a crate on a floor.
  Invalid texels are filled by dilation, and the bake warns when over a quarter of a region's covered
  texels are filled, as for a floor partly under an outward-wound building, which would take outdoor light. If **no** texel of a region is valid, as for a floor
  inside a room made of an outward-wound box, the traced values are kept as they are and the bake warns.
- **No directional data** in the first version. Normal maps do not affect the baked term. If added later, the extra
  coefficients go into more regions of the *same* texture, so still no new slot.
- **Exposure** is baked in and is an input: changing it makes the bake stale. It cannot be applied later, because
  lights scale with exposure while ambient, sky cube and unlit colour are already exposed. The bake uses the primary camera
  (`--camera`, else the first active one by ID, as the runtime chooses) and warns when another camera of the scene has another exposure.
- **Sky source.** The target asset **as it will be after publishing** (Decision 5), not as the camera sees it now: a camera
  without an asset gets the target, and with it the target's global environment instead of its ambient. Without a global environment
  the sky is the primary camera's ambient. The input hash uses the same choice, so a bake is `fresh` right after its publish. The cube is read at mip 0. The runtime's own diffuse uses separately supplied coefficients
  (`indirect.rs:53-58`). If the two differ by more than 5% on any of the six axes, the bake warns.
- **Atmosphere.** The primary camera's atmosphere supplies the sky and takes light from the suns, as at run time
  (`docs/rendering-atmosphere.md`, "Sunlight on surfaces" and "Sky light on surfaces"). It counts under the conditions of the
  desktop host (`engine-desktop/src/renderer/atmosphere.rs:56-59`): settings, the sky or the aerial pass on, `intensity` above zero.
  - **Suns:** the first four enabled directional lights by entity ID, static or not. A static one among them enters the bake with
    `colour * lux * exposure` times what `AtmosphereFrame::attenuate_sun` leaves of it, a fifth one unattenuated. `intensity` does not
    change this light.
  - **Sky:** a cube of 64 x 64 texels per face from `SkyModel` and `sky_radiance`, summed over the suns with `irradiance * intensity`,
    without the disks, plus the ambient. It holds the planet below the horizon. This is the integral of
    `atmosphere_environment.wgsl`, which lights unmapped surfaces. A separate model gives an error of the cube below 1%
    for the diffuse light, also at an anisotropy of 0.98.
  - **No sky** is baked when the target has a global environment, which replaces the sky at run time too
    (`indirect/material.wgsl:26-29`), when `engine.atmosphere.lighting` is off in the camera, without a sun, or with `sky: realtime`.
    The suns are attenuated all the same.
  - **Altitude:** the world height of the primary camera as authored, at least 0, in steps of 1 mm. There is one per bake, as there
    is one per view. A camera that moves far up or down at run time sees a live sky and sun that the maps do not follow.
  - **Other cameras** that would give other values get a warning.
  - `lightmap.atmosphere.unsupported` is left for settings out of range. The project loader refuses those first.
- **Each source of light under an atmosphere, once.** For a mesh with a `Replace` binding:

| Source | Map | Live | Why it counts once |
| --- | --- | --- | --- |
| Constant ambient | in the sky cube | no | `Replace` drops `probe_diffuse`, which holds it (`indirect/material.wgsl:59-71`) |
| Atmosphere sky, diffuse | in the sky cube, with occlusion and bounces | no | added to the same `probe_diffuse` (`:62-66`) and dropped with it |
| Atmosphere sky, highlights | no | yes | the specular term does not depend on the binding (`:73-80`), and bounces have none |
| Global environment | instead of the sky | highlights only | the shader uses one or the other (`:28`), and so does the bake |
| Direct sun | no | attenuated, with shadows | lights enter a path only after a reflection |
| Bounced sun | static suns, attenuated once | no | the live light list is attenuated once per frame, the bake once by itself |
| Sun disk | no | in the picture of the sky only | the sun is a light; a disk in the cube would be a second one |
| Light from the planet | in the lower half of the cube | highlights only | as the sky |
| Aerial perspective, fog | no | yes | full-screen passes after the surfaces are shaded; the bake lets light through between surfaces |
| Clouds and their shadows | no | yes | the live sky light has no clouds either. A cloud shadow dims the direct sun, and the bounced sun in the map stays |

  With an `Add` binding (`sky: realtime`) the map holds only bounced lights, and ambient and sky stay live. Meshes without a map keep all
  live terms. The one gap is that of every light: a sun that is not static lights the baked sky but has no baked bounce.
- Skinned, morphing, dynamic-body, stream-textured and runtime-generated meshes are refused as static.
  So are meshes and lights that an animation or animation graph player, a sequence timeline, a ragdoll (its bones), a
  vehicle (its wheel visuals) or a remote network replica moves, directly or through an ancestor. Motion by scripts or
  native systems is not detected.
- **Absolute positions.** An `engine.AbsolutePosition` places its entity as in a running world whose origin is zero.
  World positions are `f32`, so far from the origin the bake rounds them: the spacing is about 1 mm at 10 km, 8 mm at
  100 km and 6 cm at 1000 km. A game with `engine.LargeWorld` recomputes positions from `f64` relative to a moved origin,
  so there its geometry can differ from the baked geometry by that rounding. The bake warns with the list of static meshes
  and lights over 10 km from the origin on any axis; directional lights are left out, because their position is unused.

### 5. Storage, invalidation, stale or missing bakes

- **Unchanged format.** The bake replaces only the `lightmaps` array of one `indirect` asset, the *target*,
  and keeps its environment and probes. A second asset with copied environments was rejected: both would count toward the 128 MiB.
- **Cameras.** A binding is checked against the *active* camera's asset, and a mismatch fails the whole frame
  (`runtime/render3d.rs:540-554`). So all `Camera3D` entities of the scene, active or not, are handled in the
  same transaction: the target is the one asset that they name, or a new asset if none names one, and
  every camera without an asset is pointed at it. If any camera names a different asset, the bake is
  refused and names the camera (`lightmap.camera.conflict`). A camera that gains an asset also gains its environment; the report lists these cameras.
- **Files** in `assets/lightmaps/<scene key>/`: payloads `lm-<16 hex>-<n>.rgb9e5` (`.rgb32f` from earlier bakes), the record `bake.json` and, during
  a publish, `bake.pending.json`. The scene key is a sanitised scene ID plus 8 hex digits of the hash of its path. The hex digits
  in a payload name come from the BLAKE3 hash of **its own bytes**, so a different result never reuses a name. The runtime never reads the
  records. A `bake` field in the descriptor was rejected: `deny_unknown_fields` (`indirect.rs:107`) would make it a format change.
- **Input hash.** BLAKE3 over **authored** values, not resolved matrices, so it does not depend on the platform's
  arithmetic. Floats enter as `to_bits` with -0 made 0. In entity ID order: baker version; all of `BakeSettings`, by exhaustive
  destructuring so a new field cannot be forgotten; exposure and ambient; environment, rotation and
  intensity; the atmosphere as below; the `Transform` of each static entity and its ancestors, with an `engine.AbsolutePosition` in place of its position; mesh positions, normals, UV, UV2,
  colours and indices; `LightmapStatic`; material fields including `cast_shadows`; texture contents; light fields and shadow flag.
  Entity IDs enter because they seed the noise. Names and dynamic entities do not. The whole scene is
  rebaked: a per-receiver cache would be wrong, because any static object can light any other.
- **Atmosphere in the hash.** The settings, not the sky that comes from them, and only those that the bake reads. With a static sun:
  the altitude, the radii, the scattering, absorption and ozone values and the sun's diameter, which decides how it fades at the
  horizon. With a baked atmosphere sky: the same without the diameter, plus anisotropy, ground albedo and `intensity`, and colour, lux and
  rotation of each sun, static or not. Also which static lights are among the four suns. `aerial_perspective_scale` never enters.
  The altitude is the only derived number in the hash; its rounding to 1 mm keeps it equal on all platforms. A
  scene whose atmosphere changes nothing has the hash it has without one, so the version of the hash did not change with this.
- **States.** `fresh` needs all of: equal input hash; payload files with the recorded hashes; and the descriptor's `lightmaps`, all
  bindings and all camera references equal to the record.

| State | Meaning | A bake |
| --- | --- | --- |
| `missing` | No record, no maps, no bindings | bakes |
| `fresh` | As above | does nothing without `--force` |
| `stale` | Outputs match the record, inputs changed | bakes |
| `incomplete` | A pending record exists, or a payload is missing or damaged, or a binding, map entry or camera reference differs from the record | bakes and repairs |
| `supplied` | Maps or bindings that neither record lists | refuses without `--replace-supplied` |

- **Checked before loading.** `preflight` decides `missing`, `incomplete` and `supplied` from the JSON files and payload hashes alone.
  Only `fresh` against `stale` needs the scene to be collected.
- **Missing payloads do not block a rebake.** `Project::load` and the runtime's content loader read every payload
  (`schema/project.rs:324`, `engine-project/src/runtime/render.rs:24`), so a clone without the maps does not load. Collecting therefore uses
  `Project::load_for_graph_authoring`, which defers asset validation (`schema/project.rs:19-34`), and gives the headless runtime a copy
  without any `indirect` asset, camera reference to one, or `MeshLightmap`. It validates that scene copy, and reads the descriptors,
  the mip 0 faces of the target's environment and the sizes for the budget itself, with the loader's limits. No loader changes. Other
  scenes with missing maps do not matter either; each is rebaked on its own.
- **Open editor.** `SceneDocument::save` writes nothing when the scene file or the manifest is not what the
  editor last read or wrote, and the editor asks which version stays
  ([details](../portable-editor.md#files-changed-by-another-program)). Old bindings return only if the author
  chooses to overwrite the bake. That is then reported as `incomplete`. The command output says that an open editor must reload the scene.
- **Runtime.** A stale bake still renders. The runtime cannot detect it cheaply, so the tools report it and `project package`
  warns. A never-baked scene uses probes and ambient. Broken bindings keep today's `render.lightmap.*` errors.
- **Lock.** A bake or clear holds an exclusive `.lightmap-bake.lock` in the project root, opened as `.model-import.lock` is
  (`model_import/transaction.rs:7-24`). A second one gets `lightmap.busy`.
- **Publish order:**
  1. Compare manifest, scene and descriptor with the hashes taken before they were read; a difference is `lightmap.conflict`.
  2. Write `bake.pending.json`: the old record, abandoned attempts and the new record.
  3. Write the new payloads through a temporary file and an atomic replace. A file that already has the right bytes is kept. One with
     other bytes is damaged, because its name comes from its content, and is replaced.
  4. Atomically replace the descriptor, then the manifest if the asset is new, then the scene.
  5. Atomically write `bake.json`.
  6. Delete the payloads that the old or abandoned records list and the new one does not. Delete the pending record.
- **Between the steps** every state loads with `Project::load`, but it may not draw: after the descriptor and before the scene, an old
  binding can name a map that no longer exists (`render.lightmap.indirect`). A crash there needs a rerun before the game runs.
- **Errors** in steps 2-5 restore the old bytes in reverse order and delete the new payloads that the old record does not list.
  The first file that cannot be restored ends this: undoing the steps before it could remove what that file names. The pending
  record then stays, and the state is that of a crash between two steps.
- **Crashes** run no code: the pending record remains and the state is `incomplete`. The next bake or clear moves the interrupted
  `new` record to `abandoned`, keeps the pending `old`, and takes `prior` from the pending record, never from the
  half-written files. Everything that old, abandoned or new records list counts as the baker's own, so any number of crashes in a
  row can be repaired. So a `bake.json` that differs from all pending records, for example after a change of the branch, joins `abandoned`
  too. A clear leaves it out where the list or the file would exceed its limit, because `bake.json` itself stays until the maps are gone. An abandoned record with no payload on disk and no reference in the project files is dropped; at
  most 8 are kept, counting a `new` one that the next run would add, after which only `--clear` is accepted. A bake is refused
  if the pending record, with `new` moved to `abandoned`, would exceed its size limit, so a clear can always write it.
- **Clear** restores the prior state kept in the record: the previous `lightmaps`, bindings and camera references. Its order is pending record,
  scene, manifest, descriptor, bindings, payloads, `bake.json`, pending record, so no binding ever outlives its map. The scene step leaves out
  each former binding whose index is not below the number of maps that the descriptor lists before the clear, and the bindings step writes the scene again
  with it. If the bake created the asset, clear also removes
  the camera references, the manifest entry and the descriptor file, because an empty descriptor does not load (`indirect.rs:232-236`). It works on the
  JSON files without `Project::load`, so it also works with missing payloads.
- **The records are untrusted.**
  - Payload deletion accepts only a name matching `lm-[0-9a-f]{16}-[0-7].(rgb32f|rgb9e5)`, directly in this scene's directory, a regular file and
    not a link, whose content has the recorded hash. A damaged file of that name stays, with a warning, unless a new payload replaces it.
    A payload that the former `lightmaps` name too, in any spelling of its path, is never deleted.
  - Before the first write, a bake and a clear check every other asset of the manifest, also a created asset that got another ID.
    If one uses a payload or the descriptor that would be deleted, they stop with `lightmap.record`, name the asset and change nothing.
  - `created_asset: true` removes an asset only if all of this holds: the ID is `lightmaps-<scene key>`, the kind is `indirect`, the path is
    the file `assets/lightmaps/<scene key>/indirect.json` in any spelling, and the descriptor holds nothing but `version` and maps that the records list. Otherwise clear stops with
    `lightmap.record` and changes nothing.
  - A bake into an asset that lists a payload of a record with another asset ID, in any spelling, is refused with `lightmap.record`, unless a
    record of the target lists that payload too: the target is the baked asset under a new ID, and its former state would be lost. So is a bake into a created
    asset whose descriptor was moved.
  - A bake and a clear are also refused with `lightmap.record` when a record holds former maps of an asset that the manifest does not
    declare any more. The asset must be declared under its ID again. Without former maps they go on and leave the file of that asset as it is.
  - Restored bindings must be valid `MeshLightmap` values on existing entities, and restored camera references must name `indirect` assets.
  - Descriptor, manifest and scene paths come from the project, never from a record. `confined_file` needs an existing file
    (`schema/files.rs:26-28`), so new files are built from a fixed name under a canonicalised, link-checked directory inside the root.

#### Map format

| Option | Bytes per texel in the file and in memory / on the GPU | Assessment |
| --- | --- | --- |
| RGB32F | 12 / 8 (`Rgba16Float`) | The first format. It stays the default of a descriptor, so existing projects load and count as before |
| **RGB9E5 (chosen for new bakes)** | 4 / 4 (`Rgb9e5Ufloat`) | Filterable on every device, needs no other binding layout, sampler or shader. Cannot be a render target or storage texture, which no lightmap is |
| BC6H | 1 / 1 | Needs an encoder and an optional device feature |

- **Descriptor.** Each entry of `lightmaps` takes an optional `format`, `rgb32f` (default) or `rgb9e5`. One asset can hold both.
  Any other value is an error that names the two. Environments and probes keep RGB32F.
- **One codec**, `encode_rgb9e5` and `decode_rgb9e5` in `engine-project-core/src/indirect/rgb9e5.rs`. It follows
  `EXT_texture_shared_exponent`: round to nearest, and raise the exponent when the largest mantissa rounds up to 512. The error
  of a channel is at most 1/256 of the texel's largest one, or 2^-25 for texels darker than 2^-17. Values that are not finite, negative or over
  65504 are refused as before. The format ends at 65408, so 65408..=65504 is stored as 65408, inside the same bound.
- **Validation.** The length must be exact. Every word is a finite value of at most 65408, so no content is invalid.
- **Input hash.** The format is not in it: it changes how a result is stored, not what is computed. So an RGB32F bake of an earlier version stays
  `fresh` when nothing else changed, and `--force` stores it again in RGB9E5. The next bake writes RGB9E5 in any case. The hash still
  has the version of the engine in it, so a release with another version makes bakes `stale`, as before this change.
- **Record.** `bake.json` keeps version 1 and its fields. The extension of a payload name states the format, and the whole name must follow
  from the recorded hash, the index and one of the two extensions. The length of the file is checked in that format, so a file that was only renamed is damaged, and is not deleted.
  A descriptor entry whose format differs from the record makes the state `incomplete`.
- **Older engines** refuse a descriptor with `format`, and a record with an `.rgb9e5` name. They never misread a map.

### 6. Denoising and seams

- **Denoiser:** an in-house edge-avoiding a-trous filter in texel space, guided by position, normal and the
  variance between two half-sample buffers, never across regions, and skipping neighbours that are far apart in
  world space. Rejected: Open Image Denoise (Apache-2.0, but a large native library behind FFI) and the WGSL denoiser of
  `engine-render-rt` (temporal, screen space, needs a GPU). It is optional: more samples give the same result more slowly.
- **Seams:** the first version has padding and dilation. `lightmap-seams` adds a least-squares fit that makes both sides
  of a shared 3D edge agree. Order: denoise, seam fit, dilate.
- Both settings exist from the start, so they are in the input hash. Until its node lands, turning one on is a typed `Unsupported` error.

### 7. Entry points and limits

- **CLI:** `engine project lightmaps <manifest> [--scene S] [--camera C] [--preset draft|final] [--density N]
  [--samples N] [--bounces N] [--sky baked|realtime] [--threads N] [--check | --clear] [--force]
  [--replace-supplied]`. One JSON envelope on stdout, progress and warnings on stderr. `--check` exits 1 unless `fresh`,
  and its envelope then holds the state beside `diagnostics`. An option that the action would ignore is a usage error.
- **Unwrap:** `engine project unwrap-uv2 <manifest> <mesh-asset> --output-id <new-asset>` (Decision 3), on the command line only.
- **MCP:** `lightmap_inspect` (read) and `lightmap_bake` (write, not exec: no project code runs), from a
  provider in `engine-tooling` like `ExecTools`. The server has no progress or cancel support (`engine-mcp/src/protocol.rs:167`),
  so `lightmap_bake` takes `timeout_s` (1..=1800, default 600). The limit is checked between the steps of `run` and before every
  path; reading the scene is bounded by the limits below, and a publish that has begun ends. Both tools refuse a scene, and the bake
  also an `indirect` descriptor, in `.git`, `.derived` or `target`, also when the path comes from the manifest. Their
  reports list at most 40 warnings and cameras, so that a finished bake always fits in one message.
- **Settings are not in the record**, only in the input hash. So `--check` needs the settings of the bake, and `project package`,
  which compares with the default ones, says so in its `stale` warning. It checks only scenes with a `LightmapStatic` or a bake,
  and never fails because of lightmaps.
- **Editor:** optional node; a background job through the host trait.
- **Cancel:** an atomic flag, as in the compiler (`compiler/cargo.rs:43`), polled per tile of 256 texels. Nothing is written before the bake ends, so cancel or Ctrl-C while baking leaves the project unchanged.
- **Limits, checked before allocating:** 4096 receivers, 4 M static triangles, 1024 static lights, 1 GiB decoded textures, 16384 samples,
  16 bounces, 256 threads, 4 MiB for a record and 32 MiB for a pending one. The texel budget is 128 MiB, less the 32 KiB LUT reserve
  (`indirect.rs:183`), less all other indirect data of the project, **not counting the maps being replaced**, divided by the 4 bytes of an RGB9E5 texel. Maps that stay count 12 or 4 bytes per texel, by their format. Degenerate triangles are dropped and counted.
- **Deep BVH.** The shared builder rejects trees deeper than 48 (`bvh.rs:32`). For a legal mesh that hits it, `engine-lightmap` builds a median-split
  tree instead (depth at most 22 for 4 M triangles). The shared builder stays unchanged for GPU parity.
- **Optimised in dev builds.** The dev profile has no optimisation (`Cargo.toml:40-44`). `[profile.dev.package]` sets `opt-level = 3` for `engine-lightmap` and
  `engine-bvh`, which covers CI tests and a dev-built `engine`. Quoted bake times are for release builds.

### 8. Validation

Test jobs do not run on pull requests into `train/*` (`.github/workflows/ci.yml:156`, `:373`). Every test below is therefore
**proven on the combined release train**, not on the node's own pull request.

| Check | Where | Target |
| --- | --- | --- |
| Uniform sky over an open plane | CI | texel = sky radiance within 1e-5 |
| Square unlit emitter over a floor, closed-form factor | CI, 4096 samples | within 2% |
| Sphere of radius R, albedo a, central point light of candela I, n bounces. Texel = `E0 (a + ... + a^n) / pi`, `E0 = I / R^2 * (1 - (R / range)^4)^2` | CI | within 3% |
| Colour-bleed room against a separate `f64` brute-force integrator in the test | CI | relative RMSE <= 5%, bias <= 2% |
| One small scene each, against the same integrator: directional; spot between its cones; one- and two-sided rectangle; point at 0.9 of its range; base colour texture; metallic factor; metallic texture; light without shadows; mesh with `cast_shadows: false`; rotated, scaled cube sky with six different faces | CI | relative RMSE <= 5%, bias <= 2% |
| The same plane room wound inward, wound outward with `side: back`, and with outward walls and an inward floor | CI | equal within 3% |
| Crate on a floor; floor inside an outward-wound box | CI | texels under the crate filled from outside; the enclosed floor keeps its light and warns |
| Orientation: read the output as the shader does (`uv2 * scale + offset`, 16-bit scale and offset, bilinear, top row first) on an asymmetric scene | CI | each corner matches its own world position; swapped u or v fails |
| 1 and 8 threads | CI | identical bytes |
| Baked project drawn by `GpuRenderer` against `engine_render_rt::PathTracer` with `max_bounces = n + 1` and no Russian roulette (its loop counts the camera hit as 0, `path_trace.wgsl:43-54`); unlit emitter and sky, roughness 1, corrected by the known 0.96 | Local ray-query GPU | mean absolute relative error <= 5%, 95% of non-edge pixels within 10% |
| Region orientation and no bleed between neighbours | Local GPU | read-back pixels |

The path tracer has no punctual lights, so the GPU reference covers sky and emission only. The CPU scenes cover the lights.

## Interfaces between nodes

Everything that one node calls and another implements. `lightmap-core` creates every file below except the two marked and `unwrap.rs`,
with full declarations and documentation. A function that a later node owns starts as a stub: one that returns a `Result`
returns `Unsupported`, `texels` returns an empty list and `dilate` does nothing. No caller sees the last two, because the `bake` stub
returns `Unsupported` first. So later nodes replace bodies in files that only they own. No new trait crosses a node boundary: the tools
implement the existing `engine_mcp::{Tool, ToolProvider}`. A later change to a declaration is a change to this record.

Paths: `engine-lightmap` exports the items of `error`, `types`, `settings` and `output`, and the functions `plan` and `bake`, at its
root. `texels`, `dilate`, `denoise` and `seams` are public modules that the documentation hides. `engine-tooling` exports every item of
its files below at `engine_tooling::lightmap`.

| File | Created by | Body owned by |
| --- | --- | --- |
| `engine-lightmap/src/{lib,error,types,settings,output}.rs` | core | core |
| `engine-lightmap/src/{atlas,texels,dilate}.rs` | core | `lightmap-atlas` |
| `engine-lightmap/src/bake.rs` | core | `lightmap-trace` |
| `engine-lightmap/src/denoise.rs` | core | `lightmap-denoise` |
| `engine-lightmap/src/seams.rs` | core | `lightmap-seams` |
| `engine-tooling/src/lightmap.rs`, `lightmap/{types,error}.rs` | core | core |
| `engine-tooling/src/lightmap/collect.rs` | core | `lightmap-collect` |
| `engine-tooling/src/lightmap/{publish,state,clear}.rs` | core | `lightmap-publish` |
| `engine-tooling/src/lightmap/run.rs` | core | `lightmap-cli-mcp` |
| `engine-tooling/src/lightmap/unwrap.rs` | `lightmap-unwrap` | `lightmap-unwrap` |
| `engine-bvh/src/lib.rs` | core, empty with crate docs | `lightmap-bvh-extract` (exception) |
| `engine-project-core/src/rendering3d/lightmap_static.rs` | `lightmap-authoring` (exception: it needs the schema files) | `lightmap-authoring` |

### `engine-bvh` (lightmap-bvh-extract)

Moved unchanged, so these are today's signatures; `math` and `rng` keep all their items.

```rust
pub const SAH_BINS: usize = 16;
pub const MESH_MAX_LEAF: usize = 4;
pub const MAX_BVH_DEPTH: usize = 48;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct BvhNode { pub min: [f32; 3], pub left_or_first: u32, pub max: [f32; 3], pub count: u32 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError { Budget, Depth }

pub fn build(bounds: &[math::Aabb], max_leaf: usize, leaf_base: u32, nodes: &mut Vec<BvhNode>,
    order: &mut Vec<u32>, work: &mut u64, budget: u64) -> Result<(), BuildError>;
pub fn refit(nodes: &mut [BvhNode], leaf_box: impl Fn(&BvhNode) -> math::Aabb);

pub mod math; // Vec3, Affine3, Aabb, ray_aabb, ray_triangle, vector helpers
pub mod rng;  // pcg_hash, ray_state, job_seed, Pcg, cosine_hemisphere, ...
```

`ray_triangle` returns only the distance (`engine-acoustics/src/math.rs:226-255`). `lightmap-trace` computes the barycentric
coordinates of the accepted hit itself. It also has its own `f64` triangle test: the `f32` one lets
about 1 in 15 rays through that are aimed at the edge between two walls, and a bright sky then lights
single texels of a closed room.

### `engine-lightmap` (lightmap-core)

```rust
// error.rs
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum LightmapError {
    #[error("setting {name}: {message}")]
    Setting { name: &'static str, message: String },
    /// Inconsistent input: a bad index, count or non-finite value.
    #[error("{entity}: {message}")]
    Input { entity: String, message: String },
    #[error("{what}: {value} exceeds the limit {max}")]
    Limit { what: &'static str, value: u64, max: u64 },
    #[error("no second UV set: {}", .entities.join(", "))]
    MissingUv2 { entities: Vec<String> },
    #[error("{entity}: invalid second UV set: {problem:?}")]
    InvalidUv2 { entity: String, problem: Uv2Problem },
    /// `fitting_density` is the largest texels_per_metre that fits.
    #[error("the regions do not fit; the largest density that fits is {fitting_density:?}")]
    AtlasFull { fitting_density: Option<f32> },
    #[error("cancelled")]
    Cancelled,
    /// A part whose node has not landed: "bake", "atlas", "denoise", "seams".
    #[error("not supported yet: {0}")]
    Unsupported(&'static str),
    #[error("internal error: {0}")]
    Internal(&'static str),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Uv2Problem { OutOfRange, Degenerate, Overlap { texels: u32 } }
pub type Result<T> = std::result::Result<T, LightmapError>;

// types.rs. Units: every radiance and irradiance below is already multiplied by the camera
// exposure. Lights are photometric value x exposure; ambient, cube and unlit colour are
// already exposed when authored. World space, metres, right-handed, +Y up.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeInput {
    pub meshes: Vec<BakeMesh>,
    pub textures: Vec<BakeTexture>,
    pub instances: Vec<BakeInstance>, // sorted by entity ID
    pub lights: Vec<BakeLight>,       // sorted by entity ID, then kind
    pub sky: Sky,
}
#[derive(Clone, Debug, PartialEq)]
pub struct BakeMesh {
    pub positions: Vec<[f32; 3]>,
    /// Empty, or one per vertex. A zero normal means "use the face normal".
    pub normals: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    /// Empty, or one per vertex; v = 0 is the top texel row.
    pub uv2: Vec<[f32; 2]>,
    /// Linear RGB, one per vertex.
    pub colors: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}
/// RGBA8, top row first. Sampled nearest and clamped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BakeTexture { pub size: [u32; 2], pub pixels: Vec<u8> }
#[derive(Clone, Debug, PartialEq)]
pub struct BakeInstance {
    pub entity: String,
    pub mesh: usize,
    /// Column-major world matrix.
    pub world_from_local: [[f32; 4]; 4],
    pub material: BakeMaterial,
    /// `None`: occludes and bounces only (custom shader, or `receive: false`).
    pub receiver: Option<BakeReceiver>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeReceiver {
    /// Multiplies `texels_per_metre`.
    pub density: f32,
    pub side: BakeSide,
    /// First 8 bytes, little-endian, of the BLAKE3 hash of the entity ID.
    pub seed: u64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BakeSide { #[default] Front, Back }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeMaterial {
    pub tint: [f32; 3],
    /// Index into `textures`; sRGB encoded.
    pub base_color: Option<usize>,
    pub metallic: f32,
    /// Index into `textures`; linear, metallic in blue.
    pub metallic_roughness: Option<usize>,
    /// Emits its base colour and reflects nothing.
    pub unlit: bool,
    /// False: does not block rays to lights.
    pub cast_shadows: bool,
}
// Transparent meshes and unmarked entities never enter `instances`.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeLight {
    pub entity: String,
    /// Linear colour x photometric value x exposure: lux, candela, or luminance for rectangles
    /// (already halved when two-sided).
    pub intensity: [f32; 3],
    pub shape: BakeLightShape,
    /// The light's `shadows.enabled`.
    pub casts_shadows: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BakeLightShape {
    /// Unit direction toward the light.
    Directional { toward: [f32; 3] },
    Point { position: [f32; 3], range: f32 },
    /// Unit `direction` of travel.
    Spot { position: [f32; 3], direction: [f32; 3], range: f32, cos_inner: f32, cos_outer: f32 },
    /// Unit axes; emits along `direction`.
    Rectangle { center: [f32; 3], direction: [f32; 3], tangent: [f32; 3], half_size: [f32; 2],
        range: f32, two_sided: bool },
}
#[derive(Clone, Debug, PartialEq)]
pub enum Sky {
    /// `sky: realtime`.
    None,
    Constant([f32; 3]),
    Cube {
        edge: u32,
        /// +X, -X, +Y, -Y, +Z, -Z; top row first; face axes of docs/rendering-indirect.md.
        faces: [Vec<[f32; 3]>; 6],
        /// World-to-cube directions use its inverse: `EnvironmentLightingAsset::rotation`.
        rotation: [f32; 4],
        intensity: f32,
    },
}

// settings.rs. Every field is hashed.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeSettings {
    pub texels_per_metre: f32, // 8.0; 0.01..=256
    pub samples: u32,          // 256; 2..=16384, even
    pub bounces: u32,          // 4; 1..=16
    pub max_edge: u32,         // 1024; 64..=2048
    pub padding: u32,          // 2; 1..=16
    pub sky: SkyMode,
    pub seed: u64,             // 0
    pub denoise: bool,         // false until lightmap-denoise
    pub seams: bool,           // false until lightmap-seams
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SkyMode { #[default] Baked, Realtime }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BakePreset { Draft, Final } // Draft: 2 texels/m, 64 samples, 2 bounces
impl BakeSettings {
    pub fn preset(preset: BakePreset) -> Self;
    pub fn validate(&self) -> Result<()>;
}
impl Default for BakeSettings { /* Final */ }

// output.rs
/// Not part of the result, so not hashed.
pub struct BakeControl<'a> {
    pub threads: std::num::NonZeroUsize, // at most 256
    pub cancel: &'a std::sync::atomic::AtomicBool,
    pub progress: &'a (dyn Fn(BakeProgress) + Sync),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BakeProgress { pub phase: BakePhase, pub done: u64, pub total: u64 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BakePhase { Prepare, Trace, Filter }
/// One region per receiver, in `instances` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// Index into `BakeInput::instances`.
    pub instance: usize,
    pub lightmap: usize,
    pub origin: [u32; 2],
    pub size: [u32; 2],
}
impl Region {
    /// `MeshLightmap` scale and offset for a map of `map_size` texels.
    pub fn binding(&self, map_size: [u32; 2]) -> ([f32; 2], [f32; 2]);
}
#[derive(Clone, Debug, PartialEq)]
pub struct AtlasPlan { pub map_sizes: Vec<[u32; 2]>, pub regions: Vec<Region>, pub warnings: Vec<BakeWarning> }
/// Irradiance / pi, top row first, finite, 0..=65504.
#[derive(Clone, Debug, PartialEq)]
pub struct LightmapImage { pub size: [u32; 2], pub pixels: Vec<[f32; 3]> }
#[derive(Clone, Debug, PartialEq)]
pub struct BakeOutput {
    pub maps: Vec<LightmapImage>,
    pub regions: Vec<Region>,
    pub stats: BakeStats,
    pub warnings: Vec<BakeWarning>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BakeStats {
    pub covered_texels: u64,
    pub filled_texels: u64,
    pub rays: u64,
    pub dropped_triangles: u64,
    /// RMS difference of the two half-sample buffers over their mean, halved.
    pub noise: f32,
}
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum BakeWarning {
    ChartGap { entity: String, texels: f32 },
    BlackRegion { entity: String },
    RegionInsideSolid { entity: String },
    /// `share` of the covered texels, above 0.25, was filled from neighbours.
    LargeFill { entity: String, share: f32 },
}

// atlas.rs (lightmap-atlas)
/// Validates UV2, sizes and packs. `texel_budget` bounds the sum of all map texels.
pub fn plan(input: &BakeInput, settings: &BakeSettings, texel_budget: u64) -> Result<AtlasPlan>;

// texels.rs and dilate.rs (lightmap-atlas), used by lightmap-trace. Public but hidden, in public
// modules, so that they are not dead code while `bake` is still a stub.
/// One covered texel of a region, in world space, before the choice of side.
#[derive(Clone, Copy, Debug, PartialEq)]
#[doc(hidden)]
pub struct Texel {
    pub at: [u32; 2], // within the region
    pub triangle: u32,
    pub position: glam::Vec3,
    pub normal: glam::Vec3,      // unit, interpolated or face
    pub face_normal: glam::Vec3, // unit, on the same side as `normal`
}
#[doc(hidden)]
pub fn texels(input: &BakeInput, region: &Region) -> Vec<Texel>;
/// Fills texels whose `valid` is false, and `padding` texels around the region.
/// A region without a valid texel is left unchanged.
#[doc(hidden)]
pub fn dilate(map: &mut LightmapImage, region: &Region, valid: &[bool], padding: u32);

// denoise.rs (lightmap-denoise) and seams.rs (lightmap-seams), called by bake.rs in this order
#[doc(hidden)]
pub struct TracedRegion {
    pub region: Region,
    pub texels: Vec<Texel>,
    pub halves: [Vec<[f32; 3]>; 2], // one value per texel, each from half the samples
    pub valid: Vec<bool>,           // one per texel
}
#[doc(hidden)]
pub fn denoise(region: &mut TracedRegion) -> Result<()>;
#[doc(hidden)]
pub fn fit_seams(input: &BakeInput, regions: &[TracedRegion], maps: &mut [LightmapImage]) -> Result<()>;

// bake.rs (lightmap-trace)
/// Bakes `plan`. The same input, settings and plan give the same bytes for any thread count.
pub fn bake(input: &BakeInput, settings: &BakeSettings, plan: &AtlasPlan, control: &BakeControl<'_>)
    -> Result<BakeOutput>;
```

### `engine-project-core` (lightmap-authoring)

```rust
/// Marks a mesh or light as static for lightmap baking.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct LightmapStatic {
    pub version: u32,       // 1
    pub density: f32,       // 1.0; 0.01..=100
    pub receive: bool,      // true
    pub side: LightmapSide, // front
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LightmapSide { #[default] Front, Back }
impl LightmapStatic {
    pub fn validate(&self) -> Result<()>; // lightmap_static.invalid
}
// Components gains `lightmap_static: Option<LightmapStatic>`, renamed "LightmapStatic".
```

On an entity with a light and no mesh, the last three fields must keep their defaults.

### `engine-tooling::lightmap` (lightmap-core)

```rust
// error.rs
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LightmapToolError {
    #[error(transparent)] Bake(#[from] engine_lightmap::LightmapError),
    #[error(transparent)] Project(#[from] engine_project::Error),
    #[error("cameras whose atmosphere is out of range: {}", .cameras.join(", "))]
    AtmosphereUnsupported { cameras: Vec<String> },
    #[error("sky realtime cannot be combined with the local probes of {asset}")]
    SkyRealtimeWithProbes { asset: String },
    #[error("camera {camera} uses {asset}, but the bake targets {target}")]
    CameraConflict { camera: String, asset: String, target: String },
    #[error("the scene has no Camera3D")]
    NoCamera,
    #[error("{entity} cannot be static: {reason}")]
    NotStatic { entity: String, reason: String },
    #[error("nothing is marked LightmapStatic to receive light")]
    NothingToBake,
    #[error("{asset} holds lightmaps that this tool did not bake")]
    Supplied { asset: String },
    #[error("{path} changed during the bake")]
    Conflict { path: PathBuf },
    #[error("another lightmap bake is running")]
    Busy,
    #[error("invalid bake record {path}: {message}")]
    Record { path: PathBuf, message: String },
    #[error("{message}; restoring the project failed: {restore}")]
    Restore { message: String, restore: String },
    #[error("not supported yet: {0}")]
    Unsupported(&'static str),
}
impl LightmapToolError {
    /// Stable code, such as `lightmap.atmosphere.unsupported`, `lightmap.sky.probes`,
    /// `lightmap.camera.conflict`, `lightmap.supplied`, `lightmap.conflict`, `lightmap.busy`.
    /// A project error keeps the code of its first diagnostic.
    pub fn code(&self) -> &str;
}

// types.rs
#[derive(Clone, Debug, Default)]
pub struct CollectRequest {
    /// Project-relative scene path; the startup scene when absent.
    pub scene: Option<PathBuf>,
    pub camera: Option<String>,
    pub settings: engine_lightmap::BakeSettings,
}
/// A file as it was when the bake read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile { pub path: PathBuf, pub hash: String }
#[derive(Clone, Debug)]
pub struct CollectedScene {
    pub input: engine_lightmap::BakeInput,
    pub settings: engine_lightmap::BakeSettings,
    pub input_hash: String,
    pub scene: SourceFile,
    pub manifest: SourceFile,
    pub target: BakeTarget,
    /// Every Camera3D that has no asset and must be pointed at the target.
    pub cameras_to_set: Vec<String>,
    pub exposure: f32,
    pub texel_budget: u64,
    pub warnings: Vec<ToolWarning>,
}
#[derive(Clone, Debug)]
pub enum BakeTarget {
    Existing { asset: String, descriptor: SourceFile },
    /// The ID and project-relative path to create.
    New { asset: String, path: PathBuf },
}
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ToolWarning {
    LightsWithoutShadows { lights: Vec<String> },
    FarFromOrigin { entities: Vec<String> },
    CameraExposureDiffers { camera: String, exposure: f32 },
    CameraAtmosphereDiffers { camera: String },
    EnvironmentMismatch { asset: String, relative: f32 },
    LodMismatch { entity: String, level: usize },
    ScreenGiReplacesLightmap { camera: String },
    FileNotDeleted { path: PathBuf },
    Bake(engine_lightmap::BakeWarning),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BakeState { Missing, Fresh, Stale, Incomplete, Supplied }

/// `bake.json`; `bake.pending.json` is a `PendingRecord`. Unknown fields rejected.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakeRecord {
    pub version: u32, // 1
    pub baker: String,
    pub scene: PathBuf,
    pub asset: String,
    pub created_asset: bool,
    pub input_hash: String,
    pub exposure: f32,
    pub noise: f32,
    pub payloads: Vec<PayloadRecord>,             // in lightmap order
    pub bindings: BTreeMap<String, serde_json::Value>, // entity to MeshLightmap
    pub cameras: BTreeMap<String, String>,        // every Camera3D to its asset
    pub prior: PriorState,                        // carried over by a rebake
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayloadRecord { pub file: String, pub size: [u32; 2], pub hash: String } // `file` ends in the format
/// What `clear` restores. An absent value means the field was absent.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriorState {
    pub lightmaps: Option<serde_json::Value>,
    pub bindings: BTreeMap<String, Option<serde_json::Value>>,
    pub cameras: BTreeMap<String, Option<String>>,
}
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingRecord {
    /// The last finished bake.
    pub old: Option<BakeRecord>,
    /// Interrupted attempts since then, oldest first; at most 8.
    pub abandoned: Vec<BakeRecord>,
    /// Absent while clearing.
    pub new: Option<BakeRecord>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PublishOptions {
    pub replace_supplied: bool,
    /// Test hook, like `persistence::FailureInjection`.
    #[doc(hidden)]
    pub fault: Option<(PublishStep, FaultKind)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishStep { Pending, Payloads, Descriptor, Manifest, Scene, Bindings, Record, Delete, Finish }
/// `Error` returns through rollback; `Crash` returns at once and leaves the files as they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind { Error, Crash }
#[derive(Clone, Debug)]
pub struct PublishReport { pub record: BakeRecord, pub warnings: Vec<ToolWarning> }

#[derive(Clone, Debug, Default)]
pub struct RunRequest { pub collect: CollectRequest, pub force: bool, pub replace_supplied: bool }
#[derive(Clone, Debug)]
pub struct RunReport {
    pub state_before: BakeState,
    pub baked: bool,
    pub record: Option<BakeRecord>,
    pub stats: Option<engine_lightmap::BakeStats>,
    pub cameras_set: Vec<String>,
    pub warnings: Vec<ToolWarning>,
}
pub type Result<T> = std::result::Result<T, LightmapToolError>;

// collect.rs (lightmap-collect). Reads the source hashes first; works with missing payloads.
pub fn collect(manifest: &Path, request: &CollectRequest) -> Result<CollectedScene>;
// publish.rs, state.rs, clear.rs (lightmap-publish)
/// Exclusive project lock, held from before `collect` until after `publish`.
pub struct BakeLock { /* private file handle */ }
pub fn lock(root: &Path) -> Result<BakeLock>;
pub fn publish(lock: &BakeLock, collected: &CollectedScene, output: &engine_lightmap::BakeOutput,
    options: PublishOptions) -> Result<PublishReport>;
/// The state as far as the files alone decide it: `Missing`, `Incomplete` or `Supplied`.
/// `None` means `Fresh` or `Stale`, which needs `state`. Reads no scene content.
pub fn preflight(manifest: &Path, scene: Option<&Path>) -> Result<Option<BakeState>>;
/// Repeats the checks of `preflight`, then compares the input hash.
pub fn state(collected: &CollectedScene) -> Result<BakeState>;
pub fn clear(lock: &BakeLock, manifest: &Path, scene: Option<&Path>, options: PublishOptions)
    -> Result<Vec<ToolWarning>>;
// run.rs (lightmap-cli-mcp); also called by gpu-validation, the editor and later nodes
pub fn run(manifest: &Path, request: &RunRequest, control: &engine_lightmap::BakeControl<'_>)
    -> Result<RunReport>;
pub struct Inspection { pub state: BakeState, pub record: Option<BakeRecord>, pub warnings: Vec<ToolWarning> }
/// `preflight`, then `collect` and `state` when the files do not decide. No lock, no write.
pub fn inspect(manifest: &Path, request: &CollectRequest) -> Result<Inspection>;
```

Codes of `LightmapToolError`, one per error:

| Error | Code |
| --- | --- |
| `AtmosphereUnsupported` | `lightmap.atmosphere.unsupported` |
| `SkyRealtimeWithProbes` | `lightmap.sky.probes` |
| `CameraConflict`, `NoCamera` | `lightmap.camera.conflict`, `lightmap.camera.missing` |
| `NotStatic`, `NothingToBake` | `lightmap.static.invalid`, `lightmap.static.missing` |
| `Supplied`, `Conflict`, `Busy` | `lightmap.supplied`, `lightmap.conflict`, `lightmap.busy` |
| `Record`, `Restore`, `Unsupported` | `lightmap.record`, `lightmap.restore`, `lightmap.unsupported` |
| `Bake` with `Setting`, `Input`, `Limit` | `lightmap.setting`, `lightmap.input`, `lightmap.limit` |
| `Bake` with `MissingUv2`, `InvalidUv2`, `AtlasFull` | `lightmap.uv2.missing`, `lightmap.uv2.invalid`, `lightmap.atlas.full` |
| `Bake` with `Cancelled`, `Unsupported`, `Internal` | `lightmap.cancelled`, `lightmap.bake.unsupported`, `lightmap.internal` |

`ToolWarning` includes the warnings of `AtlasPlan` and `BakeOutput` through `Bake`. The publish node maps `sky` to the binding
mode: `Baked` gives `Replace`, `Realtime` gives `Add`.

## Consequences

- No WGSL, instance-layout or Hi-Z compaction change, so the Hi-Z residual risk does not arise.
- Two new crates; `engine-acoustics` keeps its public paths. One new authored component.
- `engine-lightmap` and `engine-bvh` are optimised in dev builds, so debugging them is harder and their first build slower.
- Dynamic objects get no baked light: probe capture is separate work.
- AO still darkens the baked diffuse, and screen or ray-traced GI still replaces it. The bake warns if a camera enables the latter.
- Baked files are large binaries (4 MiB per 1024 map, 12 MiB in RGB32F). Each game decides whether to commit them.

## Risks

- **The project-wide 128 MiB limit** will be the first practical limit for multi-scene games.
  RGB9E5 maps triple the capacity, to 31 maps of 1024 x 1024 for the whole project; per-scene loading would be a separate design.
- **Fireflies** from small unlit emitters, which are found only by chance. The noise estimate exposes them; emitter sampling is the later fix.
- **Moved acoustics code** could break CPU/GPU parity. The node is a pure move, checked by byte-level tests and one local GPU parity run.
- **Light leaks** through thin walls: normal offset and the solid test only. Lights without shadows leak by design and are listed.
- **A running game** that reloads files during a publish was not studied. Bake with the game stopped.
- **Bake time** is an estimate until `lightmap-trace` measures it.

## Revisit when

Bakes exceed 10 minutes; normal-mapped static surfaces look flat; a game needs baked direct light on many
lights; or materials gain an emissive field.
