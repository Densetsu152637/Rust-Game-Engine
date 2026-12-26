# Desktop material texture residency

Call `renderer.enable_texture_streaming(128 << 20, 8 << 20)?` on a new
`GpuRenderer` before creating its scene pipeline. Omit the call for the
default eager cache. Creating a fresh renderer restores eager allocation.
No optional adapter features are required. The device must support the
source dimensions. The existing frame validator still checks full CPU
snapshots against `RenderLimits` and rejects malformed data.

Each rendered 3D view gets one transfer allowance. Count XR eyes separately.
The cache keys immutable base colour, normal and metallic-roughness images
by shared Arc identity. It keeps a separate, centre-sampled coarse mip
(maximum edge 128) and streams complete rows of level zero for meshes
covering at least half a viewport height by projected bounding diameter.
A transformed bounding box outside any camera frustum plane keeps its
coarse mip but cannot compete for detail. Largest visible diameter wins,
with stable draw order for ties. Query `renderer.material_mip(&source)`
for the last binding of an individual immutable source. A missing authored
mip needs no additional file. Centre sampling can alias fine patterns.
A new Arc invalidates old detail.

If a full image cannot fit alongside pinned mips or even one row exceeds
the transfer limit, the renderer keeps the coarse level. All newly needed
coarse levels must fit together in the transfer allowance and the pinned
set must fit the storage budget. Otherwise the view returns an error.
Read `renderer.texture_residency()` for allocation, transfer, sharp,
coarse and retirement counts. It returns `None` on the eager path.

The cache reserves the full destination before uploading any detail.
Queue order makes the final rows visible before the first sharp draw.
Retreat or disappearance cancels pending work. A GPU completion callback
guards release and reuse of those bytes. Detail defers under pressure.
Changing the pinned set can require a bounded device wait. The limit
covers RGBA8 material payloads, including pending and retired images.
CPU sources, driver overhead, transient copy staging, render targets,
external streams, sprite uploads and other caches have separate costs.

## Reproduce

Commands below await hosted or hardware verification.

```sh
cargo test --locked -p engine-desktop --lib scene3d::residency
cargo test --locked -p engine-desktop --example opt_texture_residency
cargo test --locked -p engine-desktop --example opt_texture_residency -- --ignored
cargo run --release --locked -p engine-desktop --example opt_texture_residency
cargo run --release --locked -p engine-desktop --example opt_texture_residency -- --full
```

The ignored test and both runs use a native adapter. The smoke run uses
eight 512-square sources. The full run generates eight 4096-square RGBA8
sources in memory (512 MiB of base levels) and reuses those immutable
snapshots. Allow room for the eager baseline and its staging copies.
Each of two passes visits all eight panels, approaching for detail and
retreating for eviction. These panels isolate material cost. The geometry
workload and combined boss scene need separate validation.

Follow the [replay protocol](timings.md) and save JSON with revision and
compiler. The full candidate uses 128 MiB of residency and 8 MiB per view.
Per-frame observations follow measured run order. They include the focused
panel's mip, sharp source count, retiring bytes and summed absolute horizontal
red differences as an edge contrast measure. Settled close-ups require a
non-flat image and the same full-frame pixel digest as eager rendering.
Transition pixels can differ. The replay checks retreat to coarse storage
and both candidate limits. GPU bytes are logical texture payloads, allocations
count texture objects and work counts draws. CPU percentiles include
synchronous readback and image validation. GPU timestamps and process RSS
remain unavailable. No performance improvement has been measured.