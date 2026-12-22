# engine-lightmap

Offline CPU lightmap baker for static meshes: it lays out atlas regions from the second UV set
and path-traces the indirect light of each texel. It is a pure library without ECS,
project-format, device or window dependency; `engine-tooling` reads the project, calls it and
publishes the result.

Games do not compile it. They link `engine-tooling` for their entry point, but the baker is
behind that crate's default feature `lightmap`, which the generated game manifest turns off.

**Status: not a working baker yet.** The input, settings, output and error types are final, and
`BakeSettings` and `Region::binding` work. `plan` and `bake` return `LightmapError::Unsupported`
until the roadmap nodes `lightmap-atlas` and `lightmap-trace` land.

- `plan(input, settings, texel_budget)` checks the second UV sets and packs one region per
  receiver into at most 8 maps.
- `bake(input, settings, plan, control)` returns the maps as irradiance / pi with the camera
  exposure applied, the unit of the engine's `indirect` asset. The same input gives the same
  bytes for any thread count.
- `Region::binding(map_size)` gives the scale and offset of a `MeshLightmap` component.

The design, limits and validation targets are in the
[lightmap baker decision](../../docs/decisions/lightmap-baker.md).
