# engine-lightmap

Offline CPU lightmap baker for static meshes: it lays out atlas regions from the second UV set
and path-traces the indirect light of each texel. It is a pure library without ECS,
project-format, device or window dependency; `engine-tooling` reads the project, calls it and
publishes the result.

Games do not compile it. They link `engine-tooling` for their entry point, but the baker is
behind that crate's default feature `lightmap`, which the generated game manifest turns off.

**Status: not a working baker yet.** The input, settings, output and error types are final, and
`BakeSettings`, `plan` and `Region::binding` work. `bake` returns `LightmapError::Unsupported`
until the roadmap node `lightmap-trace` lands.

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
  bytes for any thread count.
- `Region::binding(map_size)` gives the scale and offset of a `MeshLightmap` component.

The design, limits and validation targets are in the
[lightmap baker decision](../../docs/decisions/lightmap-baker.md).
