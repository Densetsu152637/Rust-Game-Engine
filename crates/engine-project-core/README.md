# Project core

`engine-project-core` is the lowest layer of the authored-project crates: project errors and
diagnostics, `schema` and the component catalog, content loading, persistence, input, events,
the authored components, descriptors and validators of every area, UI layout and draw
extraction, and the runtime kernel (`AuthoredId`, `ProjectResource`, `RuntimeHost`, spawning,
frame types and the native-script registry).

Games and engine crates use it through [`engine-project`](../engine-project/README.md), which
re-exports every public item at the same path (`engine_project::schema::Project`). Items marked
`#[doc(hidden)]` are shared with the other project crates and are not a supported API.

The crate never names the `Runtime` or an area service. Code that needs live runtime state
takes the `runtime::RuntimeHost` trait. The `text-scripting` feature (on by default) compiles
Rhai text scripts in the project check; `engine-project` forwards its own feature to it.

The layering is described in [Architecture](../../docs/architecture.md#engine-project-crate-layout)
and decided in [Project split](../../docs/decisions/engine-project-split.md).
