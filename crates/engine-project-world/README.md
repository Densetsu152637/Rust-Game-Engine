# Project world

`engine-project-world` is the world layer of the authored-project crates: the runtime half of
`world` (terrain, foliage, water, level streaming, procedural content, large-world coordinates
and tilemaps) and of `sequencer` (cinematic timelines).

The authored components, asset loaders and their validators are in
[`engine-project-core`](../engine-project-core/README.md); both modules re-export them by name.
It also depends on [`engine-project-net`](../engine-project-net/README.md), because a timeline
may not drive a remote replica, and on [`engine-project-sim`](../engine-project-sim/README.md)
for physics bodies and navigation input.

Games and engine crates use it through [`engine-project`](../engine-project/README.md), which
re-exports `sequencer` and, in its own `world` module, every item of `world` by name at the same
path. The function that builds a `Runtime` (`world::water::sample_scene`) is defined there. The
integration tests drive a `Runtime`, so they stay in `crates/engine-project/tests`.

The layering is described in [Architecture](../../docs/architecture.md#engine-project-crate-layout)
and decided in [Project split](../../docs/decisions/engine-project-split.md).
