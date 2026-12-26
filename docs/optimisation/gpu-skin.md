# Optional GPU skin deformation

CPU deformation remains the default. Native hosts can opt in by constructing
`engine_desktop::skin_compute::GpuSkin::new(&renderer.gpu)` from a
`GpuRenderer`. On success, insert `backend.into_resource()` into
`runtime.app_mut().world_mut()`. Log a construction error and continue on
CPU. Remove the `engine_project::simulation::skin_compute::SkinCompute`
resource to switch back. No scene schema or material changes are required.

The adapter needs compute shaders, three storage buffers and 64 invocations
per workgroup. Per-pose limits include the device's storage and dispatch
limits and the existing million-vertex and 4,096-joint ceilings. Unsupported
poses, failed readback, wrong output lengths and nonfinite results fall back
to the CPU reference. A failed submission or readback disables subsequent
dispatches on that backend. Recreate it after device recovery. A lost
graphics device still needs normal host recovery.

Morph targets run first on CPU. Each dispatch uploads 64 bytes per vertex
and 128 per joint. The shader blends positions and inverse-transpose
normals. Synchronous readback returns 32 bytes per vertex plus a 16-byte
timing slot. The CPU checks and normalizes results before publishing
`GeometryOverride` for bounds, extraction and shadow draws. Normal maps
use the existing UV derivatives. The mesh format has no authored tangent
stream. Readback, packing and fresh device buffers can outweigh compute
savings. This experimental path has no automatic selection.

On either path the binding caches joint indices and weights and retains two
mesh poses. It recycles the older mesh's vertex, normal and index storage
only when no other reader retains it. A rebind starts a fresh cache.
`engine_project::simulation::skin_compute::PreviousSkin` holds the previous
successful evaluation on the same entity, including an explicit refresh.
It is absent on the first pose and after removal. Render history consumers
must account for multiple evaluations between presentations.

## Verification and measurement

These commands await hosted or hardware verification.

```sh
cargo test --locked -p engine-project-sim skin_compute
cargo test --locked -p engine-project optional_compute
cargo test --locked -p engine-desktop --lib skin_compute
cargo test --locked -p engine-desktop --test scene3d gpu_skin_matches -- --ignored --test-threads=1
cargo run --locked --release -p engine-desktop --example opt_gpu_skin
cargo run --locked --release -p engine-desktop --example opt_gpu_skin -- --gpu --full
```

The ignored test moves a normal-mapped two-joint caster over a receiver
through three poses. Absolute component tolerance is 0.00002 for positions,
normals, axis-aligned bounds and normalized UV-edge tangents. It requires
observable shadow darkening and allows at most 12 RGBA channel samples
out of 16,384 to differ by more than two 8-bit levels.

The [replay protocol](timings.md) compares uncached CPU output against
reused topology. By default both run on CPU. Add `--gpu` to run the
candidate on GPU and abort if unavailable. Timestamp queries are optional.
Smoke uses 31 rings of 31 vertices over six frames. Independently add
`--full` for 1,000 rings of 1,000 vertices, two million triangles and 30
frames. The seed sets the number of radial ripples. This isolates geometry
and excludes texture streaming, screen rendering and gameplay. It cannot
establish integrated boss performance.

Before measuring, every GPU position and normal must match the CPU within
0.00002. Each measured pose must reproduce its backend's full digest before
the replay records the corresponding CPU digest. The immutable fixture is
shared across runs. Pose caches reset per run. JSON `simulation_ns` includes
matrix generation, deformation, synchronization and mesh update. Frame
time also includes hashing. `gpu_ns` covers only the compute pass or is
null. `allocations` counts fresh index vectors only, `work` counts vertices
and `upload_bytes` covers compute inputs only. Memory peaks are unavailable.
Record compiler, revision and host with the report. No timings have been
collected for this change.
