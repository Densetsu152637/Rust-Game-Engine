# engine-bvh

The shared home of the deterministic bounding volume hierarchy, the vector math and ray tests,
and the random streams of the engine's CPU ray tracers. `engine-acoustics` and
`engine-lightmap` depend on it, so that there is one builder to fix. It depends only on
`bytemuck`: no ECS, project-format, device or window dependency.

The crate documentation (`src/lib.rs`) describes the current contents. The interface is fixed in
the [lightmap baker decision](../../docs/decisions/lightmap-baker.md#engine-bvh-lightmap-bvh-extract).
