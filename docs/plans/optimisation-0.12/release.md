# Engine v0.12.0 optimisation release

[Dependency graph and acceptance checks](plan.md)

## Release goals

- Ship the seven workloads below as optional, independently selectable features on train/v0.12.0 after v0.11.0. Preserve scene defaults except for runtime asset streaming as specified below. Report unsupported capabilities and keep a tested fallback for each accelerated path.
- Deliver the fourteen recommendations from the initial review, including controller selection, output selection, safe slot deletion, accessible selection, translation checks, graph creation and diagnostics, JPEG import, macOS bundle identifiers, interpolation, profiling, flow fields, motion history and shadow optimisation.
- Make every performance claim reproducible. Report a win only where repeated measurements separate it from variation. Keep a slower or inconclusive experiment out of automatic selection. Publish limitations and the actual conditions tested.
- Keep gameplay state independent of visual detail and preserve hard resource limits. Every change includes an automated correctness regression. The final comparison covers individual workloads and their interaction.

## Runtime asset streaming

This amendment supersedes earlier opt-in defaults for streaming. Games request assets on demand. Keep explicit eager compatibility and full validation for authoring and packaging. No voxel format is assumed. Each asset node adds regression tests to the hosted workspace suite and documents its switches and limits.

Use persistent bounded I/O workers for gameplay disk access, including reads before CPU affinity configuration. Respect the configured engine-cpu pools. Keep device submission, gameplay mutations and audio callbacks on their owners. Reserve urgent capacity for visible content, audio and forced loads. Apply backpressure before allocation and prevent starvation of background jobs.

A graphics payload has one steady-state owner. Transfer cooked ranges to GPU storage and release CPU copies, including snapshots. Demote to the RAM cache by asynchronous readback before retiring GPU storage by default when capacity permits or discard if caching was explicitly disabled. Restore from cache first. Discard on final release or cache exhaustion when a backing source exists. Keep gameplay data, music and other CPU consumers in RAM. Acoustic geometry can be a distinct graphics resource. Count metadata, source decoding, staging and queued allocations separately. Document any formats that require full decode.

Prefer a verified direct storage path when available. The portable wgpu path stages bounded ranges. Size outstanding bytes using observed throughput and completion latency with a conservative start and a hard global cap. Never describe staging as physical RAM bypass. Report device and backend limitations, including shared memory. Verify pressure, priority, transfer failures, cancellation, generation changes and restoration against representative assets larger than the window.

## OS file access and task isolation

Keep the existing bevy_tasks 0.20.0 runtime. Use OS reads, writes, scheduling and filesystem caching throughout the engine. Do not introduce file wrappers, disk schedulers, a virtual filesystem, a second runtime, a second file cache or a queue in front of the executor. Submit coarse blocking operations directly to IoTaskPool with priority and byte admission before submission. Queue limits refer to outstanding work on the existing executor. A separate bootstrap pool handles unavailable global I/O workers without locking in an affinity plan. Native nonblocking APIs and isolated command-line operations stay direct. The residency cache stores evicted graphics data, distinct from filesystem pages.

Keep compute capacity available during blocking I/O. Hand CPU-heavy decoding to bounded background compute jobs. Never wait for disk on a frame, mixer or compute thread. Preserve transaction order, cancellation semantics and cleanup. Audit both reads and writes across the engine, including editor, tooling, cache publication, startup, audio, saves and diagnostics. Attribute results to observed worker threads. Record driver, SDK and external process boundaries. Verify CPU progress while all I/O workers are held, then measure contention with real reads and writes. Treat latency changes as unverified until measured.

## Fixtures and decisions

Use deterministic procedural fixtures with committed generators, seeds and compact smoke variants. Avoid committing large generated assets. Support CPU-only correctness checks on hosted CI and label unavailable GPU measurements. Profile release builds on the same device, driver, build configuration, output resolution, camera path and seed. Warm up once, then alternate baseline and candidate over at least five runs per variant. Record per-run median, p95 and p99 frame time, peak resident memory and GPU memory where available. Report sample count and run ranges. Separate simulation, extraction, encoding, GPU and audio costs. Validate images or state against the reference before comparing costs. Report allocation and work counts as well as time.

| Workload | Fixture and switch | Correctness boundary |
| --- | --- | --- |
| Swarms | Seed 10,000 and 60,000 agents. Vary moving fraction, visibility and material reuse. Toggle chunk scheduling, shared fields, incremental extraction and upload independently. | State hashes match each tick. Check reordering, transparent order, topology changes and occlusion. |
| One giant boss | Generate a jointed, textured creature with shared edge rings, several detail levels per region and detailed face markings. Approach, circle and retreat. Vary residency budget and pose rate. | One actor owns collision and gameplay. Compare seams, silhouettes, pose, previous positions, texture sharpness and transition spikes. |
| Effects | Combine bursts of smoke, sparks and an attack warning. Sweep coverage, active fraction, emitter count and simulation ticks per frame. | Preserve important cues and full-resolution depth edges. Compare identical simulation seeds and measure overdraw. |
| Fluid caustics | Generate a pool with a tiled bottom, an occluder, flat water and moving waves. Compare full resolution, reduced resolution, projected fallback and off. | Refraction conserves bounded brightness. Dry and shadowed receivers stay unlit. Do not change physics. |
| Coloured shafts | Cross red and blue lights in dusty air with moving shutters and camera cuts. Sweep froxel density and local light budget. | Preserve separate colours and visibility. Compare against the full grid, including ghosting and edge stability. |
| Hall acoustics | Generate a hall with pillars, reflective panels, absorbers, moving sources, a moving listener and an opening door. Sweep ray count, path order and source count. | Preserve validated path order, delays and gains. Compare impulse histograms with fixed seeds. Check invalidation and audio deadlines. |

## Distant world rendering

Use ordinary authored meshes and the existing streaming cells. The reference is [Distant Horizons](https://modrinth.com/mod/distanthorizons/) for retaining simplified scenery over long distances. No voxel storage, block mesher, procedural world generator or game-specific format is required. Retain the existing heightfield terrain LOD and one-proxy manifest path. Make the new distance policy optional.

Fly over generated hills, buildings and bridges, return to the start, restart the process and repeat. Edit a building, switch a layer, change the world origin and teleport while jobs are pending. Verify source-aware invalidation, stable distant silhouettes and no holes or duplicate coverage during handoff. Test serial and bounded worker modes. Background workers prepare immutable mesh and draw data. The owning threads apply world mutations and submit GPU work. Measure scheduling, disk reads, warm cache hits, uploads and p99 frame stalls separately from near-field simulation.

## Integration

The graph uses one PR per node. The node ID identifies the branch suffix, test scope and changelog fragment. Each node has a dedicated implementer and independent critic. Root accepts and merges verified heads into the one release train. Paths identify primary ownership and allow necessary adjacent tests and documentation. Coordinate overlapping files before editing. The measurement node provides shared replay records and counters. Each workload owns its own fixture. The final node integrates them and updates the capability guide.

Keep the existing Linux Vulkan, DLSS 5, Reflex, signing and owner-only hardware limitations visible in the [engine roadmap](../engine-roadmap/plan.md). No part of this release requires a renderer fork or private SDK distribution.

Full-size runs must include a grouped versus unbatched draw comparison at both swarm sizes. The boss source has at least two million triangles and eight distinct 4096 by 4096 RGBA8 textures. Their base levels alone occupy 512 MiB against a 128 MiB material residency budget. Generate on demand and report source sizes, selected levels and peak committed bytes, including in-flight replacements. A smaller smoke test cannot establish full-scene acceptance.
