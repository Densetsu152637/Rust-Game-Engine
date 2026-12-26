# Skinned regions on a single actor

Native games can opt into `engine_project::simulation::region_lod`. No scene
component changes by default. Give one entity a `MeshRenderer`, a single
material and its normal collision body. Create a `RegionSkin::new(owner, regions)`
and retain it for that entity in that world. After animation and ordinary
simulation, call `skin.publish(world, &palette, Some(local_eye))?` once before
render extraction. Transform the primary camera position into actor space.
Every region uses the same bind-to-current skin palette. All views and shadow
passes use the resulting `GeometryOverride`. Pass `None` for fixed maximum
available detail. Call `skin.detach(world)` before dropping the handle to
restore the asset mesh.

Each region needs a coarse mesh and can have medium and fine meshes.
Specify increasing fine and medium entry distances in actor-local units
and a joint that tracks the region center. A level remains selected until
distance exceeds its entry threshold by 15 percent. Missing detail falls
back to the next available coarser mesh. Match edge topology, bind positions,
normals, UVs and weights at every resolution when authoring adjoining regions.
There is no runtime stitching or cross-fade.

The native writer rejects concurrent authored skin and morph bindings and
foreign geometry overrides. The shared runtime limit is one million deformed
vertices. A failed update preserves the previous output. Avoid static lightmap
baking for these moving surfaces. The CPU path allocates a combined mesh each
frame and does not provide previous-position attributes across level changes.

## Reproduce the geometry comparison

These commands await hosted validation. No GPU or adapter features are needed.

```sh
cargo test --locked -p engine-project-sim --example opt_boss_lod
cargo run --release --locked -p engine-project-sim --example opt_boss_lod
cargo run --release --locked -p engine-project-sim --example opt_boss_lod -- --full
cargo run --release --locked -p engine-project-sim --example opt_boss_lod -- --full --half-rate
```

The sea dragon has a tail, torso and face in that order. Each full-detail
section has 1,280 strips of 256 quads and 4,096 raised four-sided scales.
Two end fans add 508 triangles. The generator targets 2,015,740 triangles
and 999,939 vertices. It samples a procedural scale and eye pattern into
vertex colors and supplies UVs. The half-rate option repeats each pose twice
while the camera keeps moving.

The [replay protocol](timings.md) compares fixed finest detail against
adaptive selection. Frames 0 through 8 approach the face, frame 20 faces the
tail and frames 32 through 40 retreat. Match `geometry_by_run` to
`report.runs` by run and frame index. Each frame lists levels (0 coarse, 1
medium, 2 fine), changed regions, deformed vertices and triangles supplied
per unculled camera or shadow pass. Inspect `simulation_ns` on transition
frames for publication spikes. Total CPU time includes seam validation and
hashing of shared pose samples and markings. A seam mismatch or replay
digest mismatch invalidates the comparison.

This headless comparison does not measure raster visibility, silhouettes
between samples, actual shadow draws, GPU time or texture residency. For the
separate eight-texture residency workload after train integration, run
`cargo run --release --locked -p engine-desktop --example opt_texture_residency -- --full`.
Combined visual acceptance and performance measurements remain open.
