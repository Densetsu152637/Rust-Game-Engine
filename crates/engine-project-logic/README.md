# Project logic

`engine-project-logic` is the game logic layer of the authored-project crates: the runtime
halves of `ai` (behavior trees, state trees, perception, environment queries, smart objects),
`gameplay` (abilities, inventories, quests and dialogue) and `scripting` (visual script graphs
and text scripts).

The authored components, graph node kinds and their validators are in
[`engine-project-core`](../engine-project-core/README.md); the three modules re-export them by
name. It also depends on [`engine-project-sim`](../engine-project-sim/README.md) for navigation
and physics queries. The `text-scripting` feature (on by default) runs Rhai text scripts;
without it, a scene with a live `engine.TextScript` fails with `script.text.disabled`.

Games and engine crates use it through [`engine-project`](../engine-project/README.md), which
re-exports the three modules and forwards the feature. The integration tests drive a `Runtime`,
so they stay in `crates/engine-project/tests`.

The layering is described in [Architecture](../../docs/architecture.md#engine-project-crate-layout)
and decided in [Project split](../../docs/decisions/engine-project-split.md).
