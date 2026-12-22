# Project UI

`engine-project-ui` is the UI layer of the authored-project crates: the runtime half of
`ui_tree` (interaction, style resolution, data binding, the shaping text backend, the
accessibility tree, document editing, previews and the ECS integration), and the
`accessibility`, `captions`, `localization`, `remap_ui` and `world_text` modules.

The authored types, their validators, layout and draw extraction are in
[`engine-project-core`](../engine-project-core/README.md), the only project crate this one
depends on; each module here re-exports its core half by name.

Games and engine crates use it through [`engine-project`](../engine-project/README.md), which
re-exports every module at the same path (`engine_project::ui_tree::GameUi`). Items marked
`#[doc(hidden)]` are shared with the other project crates and are not a supported API. The
integration tests drive a `Runtime`, so they stay in `crates/engine-project/tests`.

The layering is described in [Architecture](../../docs/architecture.md#engine-project-crate-layout)
and decided in [Project split](../../docs/decisions/engine-project-split.md).
