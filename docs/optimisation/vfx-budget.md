# Particle pass batching and cosmetic coverage

Use `ScenePipeline::set_particle_budget(Some(policy))` before ticking, with
`policy` of type `engine_render_pipeline::particles::ParticleBudget`.

- Set `batch` to share one compute pass across independent pools within each
  tick. Integration, depth collision, emission and compaction still dispatch
  in order for each pool. Origin shifts keep their own submission.
- Set `pixels` to the per-view cosmetic allowance, or `u64::MAX` for
  unrestricted drawing. Add only expendable emitter IDs to `cosmetics`,
  a map from stable ID to priority. Keep attack warnings out of this map.
  Update the policy before reusing a cosmetic ID for a protected effect.
- Pass `None` to restore the default separate passes and unrestricted draws.
  The policy requires no additional adapter features. Existing direct draw
  and hard-edge fallbacks still apply.

Higher priorities are admitted first. Ties follow the existing emitter ID
order. An emitter that cannot fit is skipped whole and smaller draws may
still fit. Survivors keep their original order, per-view alpha sort, blend
and scene depth tests. Skipped draws still simulate and can reappear on the
next view without respawning. The budget never affects collision input.

Coverage counts overlapping billboard rectangles at the emitter center,
using the current render size, projection scale, larger endpoint size and
high-water slot count. A center behind the camera costs one screen per
slot. This estimate ignores clipping, transparent texels, depth rejection,
motion away from the emitter and dead slots. It is a scheduling heuristic,
not a bound on actual fragment invocations. `ParticleViewReport` exposes
`skipped` and `estimated_pixels` (including protected draws, absent when
disabled). `ParticleTickReport` counts compute passes, dispatches and queue
submissions for the tick call, excluding view work.

## Reproduction

These commands await CI and hardware validation from the workspace root.

```sh
cargo test --locked -p engine-render-pipeline --lib particles::budget
cargo test --locked -p engine-render-pipeline --example opt_vfx_budget
cargo test --locked -p engine-render-pipeline --test gpu_particles budget:: -- --ignored --test-threads=1
cargo run --release --locked -p engine-render-pipeline --example opt_vfx_budget
cargo run --release --locked -p engine-render-pipeline --example opt_vfx_budget -- --full
```

The first two commands need only a CPU. The rest require a native headless
wgpu adapter supporting the standard scene pipeline and compute storage
buffers. A missing adapter fails the run. Run the ignored regression first
to check per-tick GPU state, repeated ticks, alpha order, protected warning
pixels against a warning-only scene, an opaque edge, perspective admission
across a repeated-tick rebase and restoration of unrestricted draws.

Each replay prints six JSON lines for sparse, dense and four-tick bursts
of smoke, sparks and a protected red warning. Seed 42 drives the emitter
seeds. Smoke runs use six frames at 128 square, full runs 120 at 1024
square. The reference uses separate passes with unlimited coverage
accounting. Each profile has two independent comparisons. `Batch` only
enables compute pass batching. `Budget` keeps separate passes and allows
two screens of cosmetic coverage. Each comparison checks GPU pool and
counter digests before measurement. Batching also checks exact scene HDR
pixel equality by digest. The timed replay checks tick IDs and spawn totals
without readbacks.

`changed_pixels` holds two arrays of per-frame measurements from the
untimed GPU validation, baseline first. Each count is the number of HDR
pixels differing from an empty render of the same view. Overlapping
billboards contribute once to this visible area. Use the separate coverage
estimate to assess overlap.

Read `timings` according to [the replay protocol](timings.md).
`sample.work` counts estimated pixels. `tick_and_draw_work` follows the
same run and frame order, with rows of tick passes, tick dispatches, tick
submissions and skipped draws. Frame CPU percentiles include waiting for
GPU completion. Simulation and encoding intervals measure host calls
including submission. GPU timestamps, memory peaks, allocator counts and
hardware fragment counts remain unavailable. No speedup has been measured.
