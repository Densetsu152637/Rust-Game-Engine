# Hosted optimisation evidence

Reviewers can open **Optimisation evidence** on an evidence change targeting
the train or on the non-draft train PR targeting main. Only changes to the
workflow or its scripts trigger PR runs and pushes to main. Once the workflow is available
on the default branch, use **Run workflow** to repeat it for a selected ref.
The dispatch option can omit software Vulkan checks.

## CPU comparisons

Each hosted Ubuntu job builds locked release examples and runs them serially
with `--full`. At most two jobs run concurrently, on separate hosts. The step
summary shows per-scenario minimum and maximum CPU frame medians, p95 and
p99 in nanoseconds across five alternating measured pairs after warmup.
Compare only the two rows for the same scenario within a job. Runner load
can vary. Overlap is inconclusive and no result changes automatic selection.

| Artifact | Coverage |
| --- | --- |
| optimisation-simulation | Swarm updates, flow fields and reflection search |
| optimisation-scenes | Boss geometry at full and half pose rate, swarm extraction |
| optimisation-world | Instance upload and grouped draws, distant world LOD, world worker planning and the cache example when present |
| optimisation-lavapipe | Software Vulkan correctness logs only |

The artifacts expire after seven days. Each CPU group includes revision and
host details, command arguments, JSON lines with raw frame samples, Markdown
tables and process peak RSS in KiB per invocation. Process RSS includes
setup and both variants together. Missing per-frame counters remain null.
See [the replay protocol](timings.md) for timing boundaries. The CPU examples
do not measure physical GPU time, texture residency or combined workload cost.

The reader checks the CPU label, Linux x86-64 target, release assertions,
seed, camera, resolution, null GPU driver, full scenario labels and frame
counts. The two boss invocations require distinct pose intervals. The reader
also checks alternating order, identical
per-frame state digests, nonnegative counters, memory peaks and percentile
ranges. A failed comparison, malformed output, timeout or missing required
example fails the job. Partial files from failed jobs are diagnostic only.

The world job requires `opt_world_workers` and looks for `opt_world_cache`
as a single-file or directory example. A missing cache fixture is listed
as unavailable. Both examples must accept `--full`, read `REPLAY_CPU` and emit one or
more replay reports, directly or under `report` or `replay`. The full worker example
uses 65,536 cells for 120 frames. The cache example uses 32 hills of
128 by 128 quads for 64 frames. Update the reader and its tests when
changing any fixture's label, settings or sweep.

## Software Vulkan

The optional Lavapipe group verifies one llvmpipe adapter and runs exact
ignored tests for Hi-Z indirect draws, particle admission and opaque edges,
and crossed light shafts across cuts and occlusion. A missing ICD is
reported as unsupported. A wrong adapter, test failure or zero matched tests
fails the group. GPU acoustics excludes software adapters. Hardware timing
and hardware-only paths remain unverified.
