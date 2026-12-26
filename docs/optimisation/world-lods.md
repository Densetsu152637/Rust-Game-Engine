# Distant mesh levels

Scene authors can add up to eight coarser meshes to an existing schema 1 cell's
`hlod` object. An example follows.

```json
{
  "file": "cells/hill.json",
  "triangles": 480,
  "levels": [
    {"file": "cells/hill-mid.json", "error_mm": 400, "triangles": 160},
    {"file": "cells/hill-far.json", "error_mm": 1600, "triangles": 40}
  ]
}
```

Use ordinary project-relative mesh files in the same cell-local coordinate space.
Keep the same silhouette and shared edge positions across neighbouring cells and
levels. The loader validates paths and strictly increasing positive integer
deviations in millimetres from the base proxy. It trusts authored error bounds
and seams. Rebuilding the proxy through `streaming_hlod` replaces the chain
with one base mesh. Reauthor extra levels after changing source geometry.

Omit `levels` for the original single-proxy policy. Rust `HlodProxy` literals
now need `levels: Vec::new()` for that policy. Setting `WorldPartition.hlod` to
false hides all proxies. Heightfield terrain is independent.

## Runtime

`HlodProxy::select_level` chooses the coarsest acceptable index across all
active camera sources. Each perspective view uses the distance to the cell box
and the camera's vertical field of view. Orthographic views use their vertical
span. Explicit streaming sources assume a 60 degree vertical field of view.
No views selects the base level. The target deviation is 0.2% of viewport
height, about 2.16 pixels at 1080p. Coarsening requires 15% spare margin.
Refinement starts at 15% above target.

The runtime updates geometry in place after a successful read. A failed
replacement keeps the displayed mesh. A missing initial level falls back to the
base file. Failed reads disable only that level until the partition reopens.
A valid coarse mesh can replace the retained tree even if the base failed. Proxies
stay visible while near cells load and carry no gameplay or collision components.
A layer switch, radius or nearest-cell cap can remove coverage. The runtime
reserves the 64 proxy updates per tick for outgoing near cells first. If the
budget runs out or the proxy cannot load, the cell keeps its last static mesh
tree under private IDs. Only transforms, hierarchy, mesh rendering data and
streaming markers remain. Scripts, collision and gameplay retire with the near
cell. The original IDs are available for reload. A retained tree counts as one
visible cell against the proxy cap but may cost as many entities and draws as
the original cell. Replacement, layer removal and partition teardown release it.
Initial exposure without previous geometry still needs a valid file and may
take multiple ticks when more than 64 proxies first enter range.

## Hosted validation and replay

Pending hosted execution. No GPU adapter features are required.

```sh
cargo test -p engine-streaming --locked
cargo test -p engine-project --locked -- streaming
cargo run --release -p engine-streaming --example opt_world_lods
cargo run --release -p engine-streaming --example opt_world_lods -- --full
```

The [replay protocol](timings.md) compares the single file with projected
selection on 8 by 8 cells for 48 frames or 64 by 64 for 360 frames. Seed 473
chooses hill, building and bridge profiles. Two views fly out and back with a
midpoint cut. Each run hashes the selected mesh profiles and cell keys.
`work` counts triangles visited and `extraction_ns` includes CPU selection,
traversal and digest updates. This isolates in-memory selection. Disk reads,
worker scheduling, cache invalidation, uploads, GPU timings, memory and allocator
activity are outside this replay. No performance gain has been established.
