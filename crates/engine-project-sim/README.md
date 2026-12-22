# Project simulation

`engine-project-sim` is the simulation layer of the authored-project crates: the runtime half
of `simulation` (rigid bodies and the physics features, animation clips and graphs, morph and
skin deformation, navigation and crowds).

The authored components, settings and their validators are in
[`engine-project-core`](../engine-project-core/README.md); `simulation` re-exports them by
name. It also depends on [`engine-project-net`](../engine-project-net/README.md), because an
animation graph may not own or animate a remote replica.

Games and engine crates use it through [`engine-project`](../engine-project/README.md), whose
`simulation` module re-exports every item by name at the same path. The functions that build a
`Runtime` (`simulation::physics::query_scene` and `debug_scene`) are defined there. The
integration tests drive a `Runtime`, so they stay in `crates/engine-project/tests`.

The layering is described in [Architecture](../../docs/architecture.md#engine-project-crate-layout)
and decided in [Project split](../../docs/decisions/engine-project-split.md).
