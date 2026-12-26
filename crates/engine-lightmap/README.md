# engine-lightmap

Offline CPU lightmap baker for static meshes: it lays out atlas regions from the second UV set
and path-traces the indirect light of each texel. It is a pure library without ECS,
project-format, device or window dependency; `engine-tooling` reads the project, calls it and
publishes the result.

Games do not compile it. They link `engine-tooling` for their entry point, but the baker is
behind that crate's default feature `lightmap`, which the generated game manifest turns off.

Set `BakeSettings::seams` to `true` to reduce lighting differences across UV2 cuts.
After denoising, the baker fits matching edges within each receiver before it fills padding.
It pairs valid texels along edges with identical endpoint positions and matching shading
normals in both mesh and world space. It skips hard and non-manifold edges. The fit uses
conjugate gradients per map and leaves the rest of the chart alone. It defaults to off.

- `plan(input, settings, texel_budget)` checks the second UV sets and packs one region per
  receiver into at most 8 maps. It rejects UVs that are not finite or outside 0..=1, charts
  without area, and overlaps, and names the entity. Charts less than 2 texels apart give a
  warning; the search stops after 2^28 edge comparisons over all receivers, after which a
  warning can be missing or overstate the gap. If the regions do not fit, the error holds the
  largest density that does. Besides the limits of the decision record, the triangles of all
  receivers may together span at most 2^30 rows and columns of texels, which bounds the time
  that a mesh of long slivers can take.
- `bake(input, settings, plan, control)` returns the maps as irradiance / pi with the camera
  exposure applied, the unit of the engine's `indirect` asset. The same input gives the same
  bytes for any thread count. The cancel flag is read before every path.
- `Region::binding(map_size)` gives the scale and offset of a `MeshLightmap` component.

## What a bake computes

The maps hold the light of the sky and of unlit meshes, and the light of static lights after 1 to
`bounces` diffuse reflections. The renderer adds the direct light of the lights and all specular
light, so nothing counts twice. The module documentation of `src/bake.rs` derives the estimator, with
its units and densities, and names the shader lines that it agrees with.

- Surfaces reflect with `base colour * (1 - metallic)`, from textures, vertex colours and tint. Both
  faces reflect. Bounces use the normal of the face, and the texel its interpolated normal.
- A light without shadows shines through walls, as it does in the renderer. A mesh with
  `cast_shadows: false` blocks no light source, but it blocks the rays between surfaces and to the sky.
- No ray leaves a closed room between two triangles that share an edge, or at the corner of two walls.
- Texels inside a closed mesh that is wound outwards, like the floor under a crate, take the light
  of their neighbours. A closed mesh that receives light on its back (`BakeSide::Back`) is a room
  and does not count.
- Closed means that the triangles at each edge have exactly the same corner positions, compared in the
  mesh's own coordinates. Moving, turning or scaling an instance never matters. The risk is a generated
  mesh that computes one corner in two ways, such as at angle 0 and at 2 pi: if the last bit differs, the
  mesh is a set of open planes to the baker, and the floor under it stays black.
- Warnings name regions that stay black, that lie in a solid, or of which over a quarter was filled.
- Unlit meshes and bright spots of the sky are found by chance. Small, bright ones need many samples;
  `BakeStats::noise` shows it.

A bake accepts at most 4,000,000 triangles over all instances, 1024 lights, 1 GiB of textures and 256
threads. It holds about 110 bytes per texel of the plan while it runs. The denoiser starts when the
trace has ended, and adds about 60 bytes per texel of the region that it works on.

Speed of a release build on a Core i7-13700KF, as `BakeStats::rays` over the time that `bake` takes,
with 256 samples and 4 bounces. The bake ran on 10 of the 24 hardware threads (5 performance cores),
and other builds kept the PC busy, so treat these as rough lower values:

| Scene | 1 thread | 10 threads |
| --- | --- | --- |
| Room with a window, sun and sky, 30 triangles | 5.8 M rays/s | 36 M rays/s |
| The same with a bumpy ground, 199,742 triangles | 2.2 M rays/s | 17 M rays/s |

## The denoiser

Both presets turn on `BakeSettings::denoise`. It is an edge-avoiding a-trous filter that reaches 14
texels and works on one region at a time. It does not mix light across creases of more than 18 degrees,
between charts, with texels inside solids or across such texels, and it stops at edges of the light that
are stronger than the noise. The noise is known from the two half-sample buffers of the tracer. Detail
that is weak against the noise gets softer; more samples keep it. Texels exchange light in equal
amounts, so the mean of a region stays the same but for rounding. `BakeStats::noise` is the noise before
the filter. The module documentation of `src/denoise.rs` says how the filter works and what is lost.

The filter runs on one thread, and the cancel flag is read between regions.

## Tests

`tests/analytic.rs` compares bakes with closed-form solutions, and `tests/reference.rs` with a separate
brute-force integrator. `tests/winding.rs`, `tests/orientation.rs` and `tests/determinism.rs` cover the
baked side and solids, the way the renderer reads the maps, and repeatability, cancelling and bad input.
They bake without the denoiser unless they say otherwise. `tests/denoise.rs` covers the filter: the noise
that it removes, and the borders that it keeps.

The design, limits and validation targets are in the
[lightmap baker decision](../../docs/decisions/lightmap-baker.md).
