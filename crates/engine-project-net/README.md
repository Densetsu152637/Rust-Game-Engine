# Project networking

`engine-project-net` is the networking layer of the authored-project crates: the runtime half
of `networking` (sessions over an `engine-network` endpoint, snapshot and delta replication,
remote calls, lag compensation and voice).

The authored components, settings and their validators are in
[`engine-project-core`](../engine-project-core/README.md), the only project crate this one
depends on; `networking` re-exports them by name. The `attach_*` functions take the core's
`RuntimeHost` trait, which `engine_project::Runtime` implements.

Games and engine crates use it through [`engine-project`](../engine-project/README.md), which
re-exports the module at the same path (`engine_project::networking::attach_server`). The
integration tests drive a `Runtime`, so they stay in `crates/engine-project/tests`.

The layering is described in [Architecture](../../docs/architecture.md#engine-project-crate-layout)
and decided in [Project split](../../docs/decisions/engine-project-split.md).
