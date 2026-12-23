# Indirect lighting and authored IBL/probes

The native pipeline validates and uploads immutable float indirect-lighting
resources, then shades built-in 3D meshes with optional per-view IBL/probes.
The module is `engine_render_pipeline::indirect`. A project loader and desktop
adapter consume externally prepared environment data and configure each view.
The authored project-to-GPU HDR fixtures have been exercised on a real adapter.

## Authored project input

Declare a project asset of kind `indirect` and reference its ID from
`Camera3D.lighting.indirect`. Absence uses constant ambient. Unsupported
authored requests return an error. A version-1 descriptor contains
`environments`, optional `global`, `probes` and optional `lightmaps` (see
[Supplied lightmaps](#supplied-lightmaps-uv2)); a set needs a global environment,
a probe or a lightmap:

```json
{
  "version": 1,
  "environments": [{"edge": 1,
    "diffuse": [[1, 1, 1], [0, 0, 0], [0, 0, 0], [0, 0, 0], [0, 0, 0],
                [0, 0, 0], [0, 0, 0], [0, 0, 0], [0, 0, 0]],
    "mips": [["px.rgb32f", "nx.rgb32f", "py.rgb32f", "ny.rgb32f",
              "pz.rgb32f", "nz.rgb32f"]]}],
  "global": {"environment": 0, "rotation": [0, 0, 0, 1], "intensity": 1},
  "probes": [{"id": "room", "positionAbsolute": [0, 0, 0],
              "scale": [1, 1, 1], "halfExtents": [4, 3, 4],
              "blendDistance": 1, "priority": 0,
              "lighting": {"environment": 0, "rotation": [0, 0, 0, 1],
                           "intensity": 1}}]
}
```

Each face file is exactly `edge * edge * 12` bytes of little-endian,
row-major, top-row-first RGB32F. The first mip is `edge` squared; each mip
halves the edge down to 1. All paths are project-relative and confined to the
project root. The loader rejects unknown fields, incorrect lengths, nonfinite
or negative radiance, radiance above 65504, invalid references/transforms,
duplicate probe IDs, and incomplete mips. It preflights every descriptor and
face length before bulk decoding, retaining the opened face handles through
decoding: at most 1 MiB per descriptor, 16 MiB for all descriptors, 4096 face
files, and 128 MiB of decoded texels across all indirect assets. Concurrent
modification of project files during loading remains unsupported; canonical
path checks and opening a file are not an atomic cross-platform operation. GPU
resources are separately bounded to 128 MiB across active view sets. The
native integrator generates the BRDF LUT; supplied cube chains must already
be GGX-prefiltered. This path does not capture probes, prefilter environments,
or bake a scene; lightmaps are consumed per mesh (below). An offline tool
produces them: see [Baking lightmaps](rendering-lightmaps.md).

Probe `positionAbsolute` is f64 world space. Extraction subtracts the applied
floating origin in f64 before producing local f32 probe volumes. A rebase
rebuilds probe volumes while retaining uploaded images. The shapes are static
world-space volumes; World terrain and foliage shaders do not yet sample IBL.

## Input and precision contract

`RadianceImage::new(size, pixels)` accepts top-row-first, linear RGB32 radiance.
Dimensions are 1..2048 per edge, pixel count must match exactly, and every channel
must be finite and within 0..65504. Upload converts to `Rgba16Float` (alpha 1) using the engine's repaired carry-aware half conversion. This introduces approximately 1/1024
relative quantization for normal half values; tiny values can underflow.
`RadianceImage::from_rgb9e5(size, words)` holds a lightmap as RGB9E5 words instead, which
upload unchanged to `Rgb9e5Ufloat`; environment faces cannot be RGB9E5. Upload never
applies sRGB conversion, exposure or an implicit clamp to 0..1. `scaled` is an
explicit validated operation: unrepresentable results fail rather than saturate.
Integrators must apply camera exposure exactly once, separately from already
exposed screen GI/reflection inputs.

`EnvironmentData::new` requires square power-of-two cube faces up to 256, with a
complete mip chain down to 1x1. Face order is +X,-X,+Y,-Y,+Z,-Z. The texture is a
six-layer D2 resource with a Cube view. For direction (x,y,z), the cube's face-local
(s,t) coordinates before mapping -1..1 to UV are:

| Face | s | t |
| --- | --- | --- |
| +X | -z/abs(x) | -y/abs(x) |
| -X | z/abs(x) | -y/abs(x) |
| +Y | x/abs(y) | z/abs(y) |
| -Y | x/abs(y) | -z/abs(y) |
| +Z | x/abs(z) | -y/abs(z) |
| -Z | -x/abs(z) | -y/abs(z) |

The supplied specular chain must already be GGX-prefiltered. The intended material
LOD is perceptual roughness times (mip_count - 1). Validation establishes dimensions
and finite data, not whether an external producer actually used GGX convolution.
No convolution, probe capture, UV unwrapping or scene baking is provided at runtime.

`DiffusePolynomial` stores preconvolved incident diffuse radiance (irradiance/pi)
in the exact local-direction basis `[1,x,y,z,xy,yz,3z*z-1,xz,x*x-y*y]`.
Normalization factors are absorbed into its nine RGB coefficient triples. Signed
finite coefficients within half magnitude are accepted; evaluation requires a
unit vector and clamps reconstructed radiance nonnegative. CPU evaluation uses
f32 and does not truncate coefficients to half. Environment rotation must rotate
the sample direction into this same local space when materials are integrated.

## Probe selection and budgets

`ProbeVolume` validates an affine invertible transform, positive half extents,
local blend distance and a stable 1..64-byte ID. Extents are at most 1,000,000;
blend distance must fit the smallest half extent. `select_probe` accepts at most
16 enabled volumes and a finite world sample position. Highest priority wins;
equal priority picks the lexicographically first ID. Duplicate IDs fail.

Selection returns at most one local index plus complementary local/global weights.
Inside the box, smoothstep of the minimum local face distance over blend distance
controls the local weight; outside it global weight is 1. Zero blend distance is
a hard boundary. Transforms can include scale: blend distance uses **local units**.
Resolve the returned volume's environment externally. The intended first material
adapter samples at a draw's transformed origin; there is no dense probe grid,
per-fragment volume interpolation or box-projected reflection correction.

`IndirectBudget` admits distinct resources atomically: at most 17 environments,
8 lightmaps, 128 MiB decoded payload (12 bytes per RGB32 texel, 4 per RGB9E5 texel), and
separately 128 MiB resident textures (8 per RGBA16 texel, 4 per RGB9E5 texel). `GpuIndirectResources::prepare` validates the whole set and device sizes
before uploading anything; its aggregate budget includes the shared BRDF LUT.
Callers sharing assets count them once in the set. This is not a global GPU
allocator, cache eviction policy or a budget for all unrelated engine textures.

## BRDF and GPU resource lifetime

`BrdfLut::prepare` computes split-sum coefficients A/B for `F0*A+B`. It follows the
existing engine BRDF's perceptual roughness floor 0.045, GGX distribution,
separable Smith masking and Schlick Fresnel, including the existing shader's
numerical regularization: NdotV >= 1e-4, distribution denominator >= 1e-7,
half-vector length and local Smith denominator >= 1e-6, and final specular
denominator >= 1e-6. Geometry retains the actual view direction before the NdotV
floor. CPU preparation uses f64 inversion/accumulation and deterministic bit-reversal
samples of the actual capped GGX distribution. Ideal GGX sampling undersamples its
remaining tail after the shader floor suppresses the narrow peak, especially at
low roughness and grazing angles. Precision promotion alone does not repair that
coverage problem. This matches the mathematical regularized shader, without
claiming bitwise agreement with its GPU f32 arithmetic.

For `u=NdotH^2`, `a=max(roughness,0.045)^4`, `k=sqrt(1e-7/pi)` and
`d=1-(1-a)*u`, the unnormalized density is `pi*D=a/max(d^2,k^2)`.
When `a>=k`, it is ordinary GGX with mass `Z=1`. Otherwise the CDF changes at
`u0=(1-k)/(1-a)`: lower mass is `T=a/(1-a)*(1/k-1)` and the constant-density
upper mass is `C=a*(k-a)/((1-a)*k^2)`, with `Z=T+C`. Inverting these two branches
spends samples on the distribution that survives the cap. The half-vector PDF is
`D_sample*NdotH/Z`, and the light-direction PDF divides by `4*VdotH`.
Integration retains both `Z` and `D_shader/D_sample`, evaluating the shader's
reconstructed, length-floored half vector separately. No shared BRDF shader is
changed by this native preparation. Independent numerical density/CDF regression
sources cover both regimes, their transition and the roughness-one endpoint;
light-direction quadrature retains its original accuracy thresholds. Bounded
standalone CPU diagnostics checked these formulas. The native CPU Cargo test
below is the regression gate. Texel centers are x=NdotV and
y=roughness at `(i+0.5)/size`. Size is 8..128, samples 64..4096, with at most
16,777,216 sample evaluations. This approximation is BRDF preparation, not lighting
baking. The LUT uploads as R=A, G=B, B=0, A=1 in `Rgba16Float`.

`check_capabilities` requires filterable Rgba16Float sampled/copy usages and six
array layers; `prepare` asks the same of Rgb9e5Ufloat when a lightmap uses it. Unsupported capability returns an error naming the missing resource
requirement. No successful
material feature status is fabricated. No optional feature is requested after the
device has been created. The native material adapter additionally validates its optional layout limits;
the legacy material layouts remain available on a restricted device.

`GpuIndirectResources` owns environment cubes, lightmaps, shared LUT and a linear
clamp sampler. They can be shared across views/resizes and dropped through normal
wgpu ownership. Preparation issues uploads and checks currently recorded errors;
it does not wait for GPU completion or confirm presented pixels. Tests use actual
readback to establish completion. There is no camera/history/scene-stage coupling.

## Supplied lightmaps (UV2)

The built-in lit shader samples a supplied lightmap through a second UV set and a
per-instance atlas region. `engine project lightmaps` bakes such maps and writes the
descriptor and the bindings ([Baking lightmaps](rendering-lightmaps.md)); maps from
another tool work the same way. The renderer only consumes the data, and
validation cannot tell whether a texture really holds irradiance.

- **Lightmap data.** `indirect` descriptors list up to 8 `lightmaps`:
  `{"size": [w, h], "path": "x.rgb9e5", "format": "rgb9e5"}`, 1..=2048 per edge,
  top row first, in one of two [formats](#lightmap-formats), counted in the same
  decoded and resident byte budgets as the cube faces. Texels are **incident diffuse
  radiance (irradiance / pi) with exposure already applied**, the same convention as
  `DiffusePolynomial`; they are uploaded with no sRGB conversion.
  The natively prepared set is `GpuIndirectResources::lightmaps`.
- **Second UV set.** `GpuMesh::from_engine_vertices_with_uv2` adds one finite pair
  per vertex in a separate vertex buffer (slot 1, `@location(4)`; `ENGINE_UV2_LAYOUT`),
  so `EngineVertex`, `ENGINE_VERTEX_LAYOUT` and every other pipeline are unchanged.
  Project `Mesh` assets carry `uv2` (glTF `TEXCOORD_1`, v down, imported when every
  vertex has it). v = 0 addresses the first (top) texel row.
- **Binding.** `SceneMesh::lightmap: Option<LightmapBinding>` selects the prepared
  lightmap index, an atlas region and a mode. The sampled coordinate is
  `uv2 * scale + offset`; the region must lie in the atlas (scale in `(0, 1]`,
  offset in `[0, 1]`, `offset + scale <= 1`), so two instances sharing one mesh can
  address different regions, or different lightmaps. Authoring is the
  `MeshLightmap` component ([project format](project-format.md#scenes)).
  Absent binding means the draw uses the unchanged pipelines and shaders.
- **Modes.** `Replace` makes the lightmap the diffuse indirect term (the probe or
  constant-ambient diffuse is dropped for that draw); `Add` adds it to the probe or
  ambient diffuse. The baked term is `albedo * (1 - metallic) * texel * (1 - F)`,
  using the same roughness Fresnel energy weight as the probe diffuse. Specular
  IBL, direct lighting, screen AO/GI/reflection precedence and unlit materials keep
  their roles (screen GI still replaces the selected diffuse term).
- **Validation.** `LightmapBinding::new` rejects nonfinite values, an index of 8 or
  more and regions outside the atlas. Rendering rejects, naming the mesh: no
  indirect scene on the view, an index beyond that scene's lightmaps, a mesh
  without UV2, and a custom `shader` (only the built-in lit shader is lightmapped;
  custom materials and sprites are unaffected and cannot opt in). Project extraction
  checks the same rules earlier, including every `MeshLods` level.
- **Instance layout (decision).** The 208-byte `EngineInstance` is unchanged. A
  binding occupies the reserved `params.yzw` words: `y` bit 0 enabled and bit 1 add,
  `z` and `w` the atlas scale and offset as `pack2x16unorm` (16-bit fractions, step
  1/65535 of the atlas, so the region is quantised; at a 2048 texel atlas that is
  0.03 texel). The lightmap *index* is not in the instance: it selects a bind group
  (`@group(1) @binding(8)`), so instances with different lightmaps are separate
  batches while instances with the same lightmap and different regions share one.
  Hi-Z compaction copies whole 208-byte records, so it needed no shader change; a
  test proves compacted survivors keep their regions.
- **Cost and limits.** Lightmapped draws use a derived pipeline (the lit shader plus
  a second vertex stream); other draws are untouched apart from the extra neutral
  binding. Bilinear filtering can bleed neighbouring atlas texels at region borders;
  pad regions when baking. A runtime `GeometryOverride` (skinning, World terrain,
  foliage, water and tilemap chunks) replaces the mesh that is validated and drawn,
  and every engine producer writes an empty `uv2`, so a `MeshLightmap` on such an
  entity is rejected with `render.lightmap.uv2`; lightmaps are unsupported for
  runtime-generated geometry, and authored `MeshLods` are ignored on an overridden
  mesh. Multiple UV-set conflicts, lightmap streaming, directional
  or spherical-harmonic lightmaps, lightmapped World terrain/foliage/water and custom
  shader opt-in remain unimplemented.

### Lightmap formats

`format` is optional and chosen per map; one asset, and one scene, can mix both. Another value
is an error.

| `format` | File, little endian | Bytes per texel: file and memory / GPU | 1024 x 1024 map | Such maps in the 128 MiB of a project |
| --- | --- | --- | --- | --- |
| `rgb32f` (default) | three `f32`: R, G, B; finite, 0..=65504 | 12 / 8 (`Rgba16Float`) | 12 MiB | 10 |
| `rgb9e5` | one `u32` | 4 / 4 (`Rgb9e5Ufloat`) | 4 MiB | 31 from a bake, which keeps 32 KiB free for the BRDF table |

An `rgb9e5` word has the red mantissa in bits 0-8, green in bits 9-17, blue in bits 18-26 and
the shared exponent `e` in bits 27-31. A channel is `mantissa * 2^(e - 24)`, so the colour
(2, 0.5, 0.25) is the word `0x88808100` and the bytes `00 81 80 88`. Every word is valid, and
the largest value is 65408. This is the format of `EXT_texture_shared_exponent`.

`engine_project::indirect::encode_rgb9e5` rounds to the nearest value and refuses what
`rgb32f` refuses. No channel is off by more than 1/256 of the largest channel of its texel
(or by 2^-25, which matters only below 2^-17), so a weak channel beside a strong one loses
precision. Values from 65408 to 65504 become 65408. `engine project lightmaps` writes
`rgb9e5`; its older maps in `rgb32f` keep working.

## Verification

CPU source tests in `tests/indirect.rs` cover invalid data, dimensions/mips, signed
diffuse evaluation, exposure overflow, atomic budgets, transformed deterministic
probe selection, limits and BRDF comparison against independent f64 light-direction quadrature of the actual regularized
shader (production samples half vectors in f32). Low-roughness .045/.1 cases
include grazing NdotV down to 5e-5, below the shader's view floor. The oracle
clusters light-direction z and azimuth near the mirror ray using explicit
change-of-variable Jacobians; it has no ideal-GGX PDF cancellation. Its 512/1024
midpoint grids must agree within 0.001 + 1% per coefficient before comparison.
The bounded 4096-sample production comparison allows 0.002 + 4% per coefficient;
GPU-upload comparison adds 0.001 for half quantization. These are declared
acceptance tolerances, not measured errors. The GPU
LUT fixture uses size 15 so its first two rows test roughness floored to .045
and exactly .1, including the first (grazing) view-angle column.

Ignored GPU source tests in `tests/gpu_indirect.rs` copy and read every uploaded
cube face/mip, read a non-square HDR lightmap, sample axes/off-axis directions and fractional LOD through the actual Cube view in a
compute shader, verify independent resource replacement does not mutate the first
set, and read LUT texels against CPU quadrature. They require a real adapter:

```text
cargo test -p engine-render-pipeline --test indirect
cargo test -p engine-render-pipeline --test gpu_indirect -- --ignored --test-threads=1 --nocapture
```

Ignored `tests/gpu_lightmap.rs` tests read the scene HDR target for lightmapped
meshes: four instances of one mesh in four atlas quadrants plus a second lightmap
and texel orientation, replace/add against constant ambient and a probe environment
(a metallic surface is unchanged, so specular is unaffected), unbound and UV2-less
draws identical to the unlightmapped path with clear errors for bad bindings, and
the Hi-Z compacted path. The authored `gpu_authored_lightmap` desktop test runs the
same through project JSON:

```text
cargo test -p engine-render-pipeline --test gpu_lightmap -- --ignored --test-threads=1 --nocapture
cargo test -p engine-desktop --test gpu_authored_lightmap -- --ignored --test-threads=1
```

## Native material adapter

Configure each view independently:

```rust,ignore
let prepared = Arc::new(GpuIndirectResources::prepare(&gpu, &environments, &[], &lut)?);
let global = EnvironmentLighting::new(0, glam::Quat::IDENTITY, 1.0)?;
let scene = Arc::new(IndirectScene::new(prepared, Some(global), probes)?);
pipeline.set_indirect(ViewId::MAIN, Some(scene))?;
// Explicitly restore legacy ambient/screen lighting:
pipeline.set_indirect(ViewId::MAIN, None)?;
```

`IndirectScene::new` validates environment indices, unique probe IDs and bounded
resource/probe counts. `EnvironmentLighting` requires a finite unit quaternion
(local environment axes to world axes) and intensity in 0..1000. Intensity includes
any desired camera exposure; the renderer does not add another exposure. The
shader rotates normals and reflected directions by the inverse rotation. Samples
use supplied diffuse irradiance/pi coefficients and GGX-prefiltered specular mips,
with split-sum BRDF coefficients. Diffuse carries nonmetallic weight and roughness
Fresnel energy weight; specular uses metallic F0 and material roughness. No sky
background, automatic probe capture, convolution or scene baking is implied.

Probe choice is evaluated at each draw's transformed origin. One highest-priority
local box blends against global lighting using the validated smooth boundary
weight; absent global data blends against the existing constant ambient instead, plus
the sky of the view's atmosphere if it has one
([rendering-atmosphere.md](rendering-atmosphere.md#sky-light-on-surfaces)).
Large meshes do not interpolate across several probes, and reflection parallax is
not box-corrected. A missing environment is different from an explicit zero-intensity
one: missing data retains legacy ambient; zero intensity intentionally supplies dark
indirect lighting. Finite input validation does not guarantee arbitrary accumulated
lighting fits the final half-float HDR target; callers still choose sensible exposure.

The pipeline keeps `SceneFrame`, `SceneMesh`, `EngineInstance` (208 bytes), group 0
and group 3 unchanged. It selects an optional material pipeline variant using the
same four groups. Legacy groups 1/2 are retained for all existing feature shaders.
The native variant adds these bindings:

| Group/binding | Resource |
| --- | --- |
| 1/4, 1/5 | global/local specular cube, or a shared black cube |
| 1/6 | BRDF LUT |
| 1/7 | linear clamp environment sampler |
| 1/8 | the draw's lightmap (a neutral 1x1 black image when it has none) |
| 2/1 | 448-byte dynamic uniform: two diffuse coefficient sets, inverse rotations, weights, mip bounds and intensity flags |

Material limits are 16 sampled textures (all of wgpu's default limit: 9 of the view
group, 7 of the material), 4 samplers and 6 uniform bindings per fragment stage, plus 3
dynamic uniform bindings. A restricted device keeps the
legacy pipeline; `set_indirect` returns a named error before changing the previous
configuration. Cross-device resource sets are rejected. No fifth group, instance
ABI change or mandatory new optional GPU feature is introduced.

The built-in material calls `engine_material_indirect_lighting`. Material graphs
inherit that call through their existing built-in template, without graph registry
or compiler edits. Raw custom shaders using the old `engine_indirect_lighting`
continue to receive ambient/screen lighting only. Opt into IBL by calling the new
material helper from raw `#import engine::material` source. Already composed legacy
source contains its neutral helper and remains neutral. The sprite implementation
of the new helper delegates to its existing unlit/ambient implementation and adds
no resource bindings. World terrain/foliage shaders and their layouts are unchanged;
this first adapter does not automatically add IBL to their custom shading paths.

Screen GI replaces the selected diffuse term rather than being added again. Screen
AO multiplies that diffuse term. An eligible screen reflection blends from IBL
specular to screen radiance with the existing roughness cutoff/fade; at full weight
it replaces IBL. With no IBL, this is the previous ambient/AO/GI/reflection behavior.
Direct lighting/shadows and explicit unlit materials retain their existing roles.

Per-view caches use resource IDs plus actual resolved coefficients/rotations/weights
in material identity, so differently illuminated draws cannot share the first draw's
uniforms. At most 4096 distinct indirect materials are admitted per view; overflow
fails before encoding. Uniform offsets/stride use device alignment and buffer/dynamic
offset budgets. Resolution happens one draw at a time; retained indirect uniforms
and texture groups are bounded by distinct material count, not an unbounded copy
of SH data per instance. Immutable prepared resources are shared across views/resizes.
Replacement/toggle releases stale material groups; camera reset clears those groups
without discarding lighting configuration. `forget_view` drops its configuration
and all view caches. Setting the same immutable Arc again leaves caches intact.

Ignored `gpu_indirect_shading` tests render native lit meshes and read actual
scene HDR pixels. They cover constant HDR irradiance, independently integrated
metallic specular/roughness response, supplied mip selection, cube/diffuse rotation,
probe priority/tie/boundary blending, per-view isolation, resize/forget, missing/empty
data and toggling, legacy custom neutrality, screen GI/AO/reflection precedence,
invalid scene references and distinct-material limits. Compiler tests
compose native, legacy and sprite variants; metadata tests cover bad rotations,
intensities and restricted limits. Run the native shaded-pixel gate with:

```text
cargo test -p engine-render-pipeline --test gpu_indirect_shading -- --ignored --test-threads=1 --nocapture
```

The authored path was verified in the isolated worktree on 2026-10-29 with
`CARGO_BUILD_JOBS=1` and that checkout's own `CARGO_TARGET_DIR`:

```text
cargo test -p engine-project --test rendering -- indirect_asset:: # 6 passed
cargo test -p engine-mcp --test tools # 56 passed
cargo test -p engine-desktop --test gpu_authored_indirect -- --ignored --test-threads=1 # 2 passed on a real adapter
cargo test -p engine-desktop --lib failed_budget_admission_keeps_previous_view_and_ignores_forged_byte_count -- --ignored --test-threads=1 # 1 passed
```

The HDR fixture loads the project, extracts a runtime frame, then renders it
through `GpuRenderer`. It checks global irradiance, local probe priority and
boundary blending, SH rotation, view isolation, disable/resize/forget and an
applied-origin rebase near 1e12. World terrain/foliage material sampling and
runtime asset reload/status remain separate work; supplied UV2 lightmaps are
described above.

## Screen-space reflections over image-based specular

`engine.ssr` ([rendering-ssr.md](rendering-ssr.md)) reuses this specular as its
fallback: the surface-material pass re-evaluates `engine_material_indirect_specular`
(the probe/environment radiance times the split-sum LUT term, without diffuse or
screen inputs) for built-in lit materials and the trace replaces it by the
traced radiance where a ray hits, leaving it untouched on a miss. Because the
LUT follows the capped shader GGX, a mirror (roughness near 0) keeps only a small
fraction of the environment; the analytic SSR term does not, so a hit can be
brighter than the surrounding miss. Native indirect lighting is optional: without
it the fallback is zero and a miss shows the opaque colour as before.
