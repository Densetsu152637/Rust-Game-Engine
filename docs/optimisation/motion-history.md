# Motion from previous mesh poses

Attach `engine_project::rendering3d::MeshMotion::default()` to an opaque
mesh entity. Enable a motion consumer such as camera motion blur. The default
without the component remains rigid motion. Transparent draws never enter
this prepass. Native `SceneRenderFrame` literals require the new
`mesh_motion: Default::default()` field. Insert a `MotionSnapshot` by draw
ID for a native draw and change its owner on replacement.

The CPU and [compute skinning](gpu-skin.md) paths both publish
`GeometryOverride`. The prepass keeps the immutable GPU vertex buffer
selected for each view's last successfully submitted scene. Model matrices
and poses advance together. An aborted scene discards staged poses. Extra
simulation evaluations, redraws of the same pose and late display composition
need no simulation-side pose advance. `PreviousSkin` describes the last
evaluation and can differ from what the viewer saw.

A new or returning draw, changed entity or scene, skin rebind, changed
index order or vertex count, selected LOD change or region transition
produces zero motion for one frame. Set `ViewData::reset_history` or call
`GpuRenderer::reset_temporal_history()` on cuts. Increment
`MeshMotion::revision` on teleport or when vertex meaning changes despite
identical index order. Identity and topology use process-local 64-bit
fingerprints. They are unsuitable for persistent keys.

## Custom shaders

Supply `MeshMotion::displaced` with the final local-space positions for
the current scene. The prepass rasterizes those positions and looks up the
previous displaced stream per view. The desktop renderer rejects mismatched
vertex counts, different indices or nonfinite positions. Match the selected
LOD. The caller must also keep bounds conservative. Arbitrary shader code
is never executed by this prepass. Other passes such as shadows are unchanged.

Direct pipeline users can call `GpuMesh::with_motion` with a
`motion_history::MotionKey::new` derived from the selected geometry and an
optional displaced engine vertex stream in corresponding order. Keep uploads
immutable. Slot 1 of this pass reads the previous position at location 4
with a 48-byte stride. No additional adapter feature is required. The
renderer retains one vertex stream per tracked draw per view across scenes,
up to 48 MB for a million vertices, plus the current upload during rendering.
Shared buffers share storage. Tagged draws can lose batching and cost a
topology hash per frame. Prefer rigid motion for undeformed geometry.

## Verification

These commands await validation. The ignored readback needs a native graphics
adapter supporting compute with three storage buffers and 64 lanes.

```sh
cargo test --locked -p engine-render-pipeline motion_history
cargo test --locked -p engine-render-pipeline engine_modules_and_builtin_shaders_are_valid
cargo test --locked -p engine-project-sim motion_history
cargo test --locked -p engine-project motion_history
cargo test --locked -p engine-desktop --test scene3d motion_history
cargo test --locked -p engine-desktop --test scene3d motion_history -- --ignored --test-threads=1
cargo run --locked --release -p engine-desktop --example opt_motion_history
cargo run --locked --release -p engine-desktop --example opt_motion_history -- --full
```

The [CPU comparison](timings.md) precomputes every second pose of the
16-joint seed-17 coil. Smoke uses six frames of 31 × 31 vertices. Full uses
30 frames of 1,000 × 1,000 vertices and two million triangles. A fixed
1920 × 1080 perspective camera projects each vertex. The rigid baseline
uses the current local position in both projections. The candidate uses
the previous committed pose. Both check the digest of current geometry.
The JSON reports per-frame RMS pixel error against the independently
projected prior pose. Candidate error must stay below 0.001 pixels and
rigid error must exceed that after frame one.

The timed CPU callback includes projection, the error oracle and hashing.
`extraction_ns` measures pose selection including the candidate topology
hash. `work` counts vertices and `allocations` counts only draw ID strings.
GPU time, rendering, texture residency, skinning and peak memory are outside
this comparison. No speed or integrated boss performance claim is made.
