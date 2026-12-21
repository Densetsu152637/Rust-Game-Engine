# Engine roadmap

Revision: 2026-12-21, PR bookkeeping sync (branch `docs/roadmap-sync-2`): every merged
PR #22-#51 maps to one node, and statuses and PR cells match GitHub, against
`origin/main` `0b2031f` (contains PRs #15-#51). Previous revision: 2026-12-21, status
sync and `std-project-split` refinement (branch `docs/roadmap-sync-1`), against
`origin/main` `790480f` (contains PRs #15-#30).
Previous revision: 2026-12-20, node-per-PR migration (doctrine 0.12), plan PR #23.
Plan owner: Claude root (single writer). This document replaced
`docs/pending-features-plan.md`, `docs/platform-and-steam-plan.md`,
`docs/advanced-engine-plan.md` and `docs/engine-expansion-plan.md`; their full text is in
Git history (last revision `bf2a9da`). The pre-migration roadmap (one node per work
package) is in Git history at `ece2648`.

## Goals

Each goal is true or false; the named check decides it.

1. **Roadmap integrity.** The node table has the columns ID, Status, Depends on, Owner,
   Paths and PR; it is acyclic; every Depends-on ID is a node; every node has exactly one
   body; the Mermaid edges and classes match the table; groups and aliases resolve.
   Check: `python docs/plans/check_roadmap.py docs/plans/engine-roadmap.md` prints `OK`
   and `python docs/plans/check_roadmap.py --self-test docs/plans/engine-roadmap.md`
   prints `SELF-TEST OK`.
2. **Platform and Steam plan closed.** Node `platform-closeout` is done: no Linux or macOS
   build-or-test claim is marked unverified. Check:
   `grep -n -i "unverified" README.md docs/platforms.md docs/desktop-packaging.md`
   returns only Developer ID signing, notarisation and physical-hardware lines.
3. **Acoustics upgrade merged and measured.** Nodes `acoustics-cathedral` and
   `acoustics-sweep` are done. Check on `main`:
   `cargo test -p engine-audio --test acoustic_comb --locked` and
   `cargo test -p engine-acoustics --test sweep --locked` pass.
4. **Coding standards met.** Every `std-*` node is done (groups `std-foundations`,
   `std-render`, `std-desktop-tooling`, `std-simulation`, `std-audio`,
   `std-network-platform`, `std-perf` and nodes `std-project-split*`,
   `std-errors-contract`). Check:
   `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`
   passes and both of these print nothing:
   `for f in crates/*/src/lib.rs; do rg -U -q 'deny\(\s*missing_docs' "$f" || echo "$f"; done`
   (every library root carries the deny attributes of step 6 of the
   [standards procedure](#standards-procedure)) and
   `cargo tree -e normal -i anyhow --workspace --depth 1 --locked | grep -oE 'engine[a-z-]* v0' | grep -vE '^engine-(desktop|tooling) v0'`
   (no workspace crate other than the tooling binary and the desktop runner depends on
   `anyhow`; external crates such as `tract-core` are ignored by the filter).
5. **Hardware-only checks recorded (deferred by the owner 2026-12-20).** Not required
   for roadmap completion while node `hw-verification` is owner-deferred; when the owner
   reinstates it, the goal is: node `hw-verification` is done: each listed device
   check has a dated pass, fail or not-available row in `docs/hardware-verification.md`
   (first column the ISO date).
   Check: `grep -cE '^\| [0-9]{4}-' docs/hardware-verification.md` (rows that start with
   a date) is at least the number of checks listed in the node.

## Scope and non-goals

- In scope: every open item from the four replaced plans and from the coding-standards
  audit (findings F1-F14), the in-flight standards and thread-affinity branches, and the
  optional editor launcher. Work done before the node-per-PR rule is kept as done nodes
  (PR column `pre-rule` or the PR numbers) with merge SHAs as evidence; see group
  `pre-rule-history`.
- Not in scope: per-feature limits already documented in feature docs ("Limits",
  "Deferred" sections) that no plan scheduled; those docs stay authoritative for
  behaviour and limits. Add a node here only when a limit gets a concrete next step.
- Non-goals (carried over and still in force): mobile, browser and console hosts;
  Steam game-server API; bundling FFmpeg; automated real Workshop uploads; DLSS on
  macOS; Unity parity or production-scale claims without measurement; real SteamPipe
  uploads from CI (manual with SteamCMD and partner credentials).

## Assumptions

- Node rule (doctrine 0.12): a node is one pull request (one branch, one implementer,
  one critic gate, one PR), typically a few hundred to about 1,500 changed lines, with
  boolean acceptance checks verifiable in that PR's CI. Sub-steps are a checklist in the
  node body. Hardware-only checks (RTX 5080, macOS present, devices) are recorded in the
  PR from a local run with the user present, like `hw-verification`.
- Size counting (estimates in node bodies): a node's size is its added plus deleted
  lines (`git diff --shortstat origin/main...HEAD`), so moved code counts twice (deleted
  from the old file, added to the new one). Splitting a file of N lines under the
  800-line limit moves about N - 650 lines (about 650 stay, leaving headroom), so it
  counts about 2 x (N - 650) plus the rewritten lines (new `mod`/`use` lines, stage
  functions, options structs). Measured with `wc -l` on `origin/main` `92ad295`. A
  mixed node targets about 1,500 counted lines. A size node whose diff is mostly
  verbatim moves (reviewed with
  `git diff --color-moved=dimmed-zebra --color-moved-ws=allow-indentation-change`) may
  reach about 3,000 counted lines (about 1,500 moved), because review reads each move
  once; larger work splits into a size node and a lints node (procedure steps 2-4 and 6)
  joined by a hard edge, or into several size nodes over disjoint files.
- Parallel implementers are allowed, each in its own worktree (user decision
  2026-12-20, replacing the 2026-11-02 one-implementer rule). Nodes without a path
  between them in the graph may run at the same time.
- Build directories (user decision 2026-12-20): every checkout or worktree builds in
  its own target directory on the F: SSD, `F:/Build-Targets/<checkout-or-task-id>`
  (set `CARGO_TARGET_DIR`), never shared between checkouts; recorded in
  [building](../building.md).
- CI runs on `push: main` and pull requests on GitHub-hosted Windows, Linux and macOS
  runners; CI-dependent nodes are accepted on their PR checks with the run id recorded.
- GPU, XR, audio-device and Steam live checks run on the Windows host (RTX 5080,
  Vulkan) with the user present; they are never inferred from headless tests.
- `Cargo.lock` is not owned: a node that adds a dependency rebases, takes `main`'s
  `Cargo.lock` as is, and runs `cargo check --workspace` so Cargo adds only the minimal
  new entries. Never run `cargo update` or regenerate the lock (that can undo PR #15's
  advisory bumps). This is not a same-path conflict. Root `Cargo.toml` is owned per table
  (`[workspace.dependencies]` entry, `[workspace] members`, `[profile.release]`), as the
  Paths column states.
- Windows formatting uses `bash scripts/ci/fmt-check.sh` (`cargo fmt --all` hits
  os error 206).
- Every render, simulation, audio and network crate uses its own `anyhow` dependency,
  not `engine_core::Result` (`rg` count 0), so their typed `--lib` checks have no
  cross-crate edges and they run in parallel after `std-foundations-core`. Only
  `engine-desktop` (1 use), `engine-editor` (4) and `engine-tooling` (15) couple through
  `engine_core::Result`, hence the edges `std-editor` -> `std-desktop-errors` and
  `std-tooling` -> `std-desktop-errors`, `std-editor`.
- Release trains (owner decision 2026-12-21, node `ci-release-train`): node PRs target the train branch `train/v0.2.0` (up to 32 node PRs; the train leaves at a 0.x.y
  increment or when full). Node PRs run cheap CI only; the train PR into `main` runs the full suite. When a train's CI fails, one implementer fixes the whole train.

## Relevant paths

`crates/` (59 crates), `.github/workflows/{ci,release}.yml`, `scripts/ci/`,
`Cargo.toml` (workspace lints and dependencies), `deny.toml`, `templates/game/`,
`examples/`, `docs/`, `docs/plans/check_roadmap.py`.

## Related docs

- [Architecture](../architecture.md), [testing](../testing.md),
  [building](../building.md), [platforms](../platforms.md),
  [desktop packaging](../desktop-packaging.md), [Steam](../steam.md),
  [using the engine](../using-the-engine.md).
- [Engine expansion validation](../engine-expansion-validation.md): kept as the
  point-in-time acceptance record of the 2026-10-24 baseline (`887848b`); it is a
  validation record, not a plan.
- [Acoustics](../acoustics.md) and its [design record](../spatial-audio-design.md);
  [DLSS](../dlss.md); [rendering architecture](../rendering-architecture.md);
  [threading](../threading.md) (once `thread-affinity` merges).
- [Coding standards](../coding-standards.md): wins on coding rules; this plan wins on
  scheduling, ownership and acceptance checks. Its per-crate procedure section is
  written only by node `std-foundations-core`, from the text below.

## Standards procedure

The per-crate procedure every `std-*` PR node applies to the crates it owns (written by
the old `std-foundations` node; `std-foundations-core` copies it into
`docs/coding-standards.md`). Each step has a boolean check; "procedure steps 1-6" in a
node's acceptance checks means these, run for each crate the node owns.

1. Errors (F1): replace `anyhow` in the crate's public API and internals with a
   `thiserror` enum (or `engine_core::Error` where the crate only forwards), drop
   `anyhow` from `[dependencies]`. Rule: code that returns `engine_core::Result`
   must compile under both aliases (use `?`, `engine_core::Context` and
   `Error::msg`, never `anyhow!`/`bail!`; `Err(Error::msg(..))?` (not `.into()`, which
   trips `clippy::useless_conversion` under `engine_typed_result`) and a plain
   `?` work under both through the bridge's `From<Error> for anyhow::Error`). One
   residual: `.context(..)` on a `Result<T, anyhow::Error>` (engine-core's own
   default-alias results) needs `.map_err(IntoStdError::into_std).context(..)`. The rule
   covers the whole crate directory, not only `src`: tests, benches, examples and
   game-source string fixtures that are compiled at runtime (for example the
   `configure` fixtures in `engine-tooling` tests) return `engine_core::Result` using
   only `?`, `Error::msg` and `Context`, because nothing type-checks them under the
   typed alias before the contract step.
   Check: `cargo tree -e normal -i anyhow -p <crate> --depth 1 --locked` does not list
   the crate, `rg -n "anyhow" crates/<crate>/src` prints nothing (for a crate that
   keeps `anyhow`, such as `engine-tooling`, only its own dependency, never the
   re-export), `bash scripts/ci/check-anyhow-reexport.sh crates/<crate>` passes (src,
   tests, benches, examples, READMEs and string fixtures), and once step 6 marks the
   crate, `bash scripts/ci/check-typed-result.sh` passes (it then includes the crate).
   Exempt until `std-errors-contract`: `engine-core` (keeps the re-export,
   `Error::from_anyhow`, the `IntoStdError for anyhow::Error` impl,
   `From<Error> for anyhow::Error`, the default arm of `lift` and the default `Result`
   alias; its internals already moved in `std-errors-core`) and `engine` (re-exports
   `engine_core::anyhow` in `crates/engine/src/lib.rs`); those two crates do steps 2-6
   in `std-foundations-core` and step 1 in the contract node.
2. Docs (F4, F10): every public item documented with `# Errors`/`# Panics`; runnable
   doctests for entry types such as `EngineApp`. Check: step 6's clippy and
   `cargo test --doc -p <crate> --locked`.
3. Panics (F8): no `unwrap`/`expect` outside tests unless the invariant is
   documented on the same line. Check: step 6.
4. Types (F7, F8b): `#[must_use]` on builders and handles; `#[non_exhaustive]` on
   growing public enums such as `Stage` and `AppState` (breaking, approved for
   v0.2.0); options structs instead of more than 6 parameters or bool flags.
   Check: `rg -n "allow\(clippy::too_many_arguments\)" crates/<crate>` prints nothing.
5. Size (F2): no non-test file over 800 lines, no function over 100. Check:
   `find crates/<crate>/src -name '*.rs' | xargs wc -l | awk '$1 > 800 && $2 != "total"'`
   prints nothing, and step 6 with `clippy::too_many_lines`.
6. Lints: add to the crate root
   `#![deny(missing_docs, clippy::missing_errors_doc, clippy::missing_panics_doc,
   clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]` with
   `#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]`
   (crate-root attributes, because a crate with `[lints] workspace = true` cannot add
   its own lint table). Check:
   `cargo clippy -p <crate> --all-targets --all-features --locked -- -D warnings`
   and `rg -U -q 'deny\(\s*missing_docs' crates/<crate>/src/lib.rs` (multiline, because
   rustfmt puts each lint of the long list on its own line).

Every `std-*` PR node records its per-crate status (steps passed, exceptions) in its own
Outcome, not in the standards doc, to avoid parallel edits of one file.

## Node table

Single authoritative store for status, edges and PRs; node bodies below do not repeat
them. Status: `pending | in progress (draft PR open) | in review | done (merged) |
blocked (reason) | owner-deferred`.

| ID | Status | Depends on | Owner | Paths | PR |
| --- | --- | --- | --- | --- | --- |
| std-project-split-seams-paths | done | std-project-split-decision, std-foundations-core, std-foundations-graph, acoustics-cathedral, thread-affinity | unassigned | `crates/engine-project/tests/public_paths.rs` (new, compile-only test of every downstream item path, decision phase 2) | #36 (merged `538ef60`) |
| std-project-split-seams-kernel | pending | std-project-split-seams-paths | unassigned | `crates/engine-project/src/runtime/{resources,scene,render,scripts,mod}.rs`, new kernel-only `crates/engine-project/src/runtime/{spawn,frame,script_registry}.rs`, `crates/engine-project/src/runtime/scheduled.rs` (new), `crates/engine-project/src/runtime/host.rs` (new), `crates/engine-project/src/scheduled_events.rs`, `crates/engine-project/src/world/coordinates/mod.rs`, `crates/engine-project/src/simulation/navigation.rs` (its import), `crates/engine-project/src/services.rs`, `crates/engine-project/src/networking/mod.rs`, `crates/engine-project/src/networking/settings.rs`, `crates/engine-project/src/transforms.rs`, `crates/engine-project/src/input/`, `crates/engine-project/src/events.rs`, kernel `use` lines in area files, `scripts/ci/check-project-layers.sh` (new), one step in `.github/workflows/ci.yml` | |
| std-project-split-seams-docs-world | pending | std-project-split-seams-kernel | unassigned | document halves of `crates/engine-project/src/{world,simulation,networking}/` and `crates/engine-project/src/acoustics.rs`; callers in `crates/engine-project/src/schema/project.rs`, `src/catalog.rs`, `src/graphs.rs`, `src/document.rs`; `scripts/ci/check-project-layers.sh` | |
| std-project-split-seams-docs-ui | pending | std-project-split-seams-docs-world | unassigned | document halves of `crates/engine-project/src/{ui_tree,captions,sequencer,ai,gameplay,scripting,localization}/`, `src/accessibility.rs`, `src/video.rs`, `src/xr.rs`, `src/world_text.rs`, `src/lighting2d.rs`; the same callers and `src/schema/model.rs` (`ScriptFunctionDecl`); `src/document.rs` and `src/simulation/mod.rs` (`prefab_entities` and `simulation::remap_animation_bindings` moved into the core layer); `src/world/pcg/generate.rs` (the call); `scripts/ci/check-project-layers.sh` | |
| std-project-split-core | pending | std-project-split-seams-docs-ui | unassigned | `crates/engine-project-core/` (new, `git mv` of the core layer), `crates/engine-project/src/lib.rs` and `crates/engine-project/Cargo.toml` (re-exports), `Cargo.toml` `[workspace] members`, `scripts/ci/check-project-layers.sh`, `crates/engine-project/tests/public_paths.rs` (add-only) | |
| std-project-split-ui | pending | std-project-split-core | unassigned | `crates/engine-project-ui/` (new), `crates/engine-project/src/lib.rs`, `crates/engine-project/Cargo.toml`, `Cargo.toml` `[workspace] members` | |
| std-project-split-net | pending | std-project-split-ui | unassigned | `crates/engine-project-net/` (new), `crates/engine-project/src/lib.rs`, `crates/engine-project/Cargo.toml`, `Cargo.toml` `[workspace] members`; `docs/decisions/engine-project-split.md` (phase-2 gate timings) | |
| std-project-split-sim | pending | std-project-split-net | unassigned | `crates/engine-project-sim/` (new), `crates/engine-project/src/lib.rs`, `crates/engine-project/Cargo.toml`, `Cargo.toml` `[workspace] members`; `crates/engine-project/src/simulation/` (new local module: by-name re-exports, `physics.rs` with `query_scene`, `debug_scene` and `simulate` moved out of `simulation/physics/request.rs`), `scripts/ci/check-project-layers.sh` (deletes its known violation) | |
| std-project-split-world | pending | std-project-split-sim | unassigned | `crates/engine-project-world/` (new), `crates/engine-project/src/lib.rs`, `crates/engine-project/Cargo.toml`, `Cargo.toml` `[workspace] members`; `crates/engine-project/src/world/` (new local module: by-name re-exports, `water.rs` with the `Runtime` run of `sample_scene` over the area crate's new `sample_world`), `scripts/ci/check-project-layers.sh` (deletes its known violation) | |
| std-project-split-logic | pending | std-project-split-world | unassigned | `crates/engine-project-logic/` (new), `crates/engine-project/src/lib.rs`, `crates/engine-project/Cargo.toml`, `Cargo.toml` `[workspace] members` | |
| std-project-split-core-size-1 | pending | std-project-split-core | unassigned | `crates/engine-project-core/src/rendering3d.rs` and new submodules (first half) | |
| std-project-split-core-size-2 | pending | std-project-split-core-size-1 | unassigned | `crates/engine-project-core/src/rendering3d/` (rest), `crates/engine-project-core/src/post.rs` | |
| std-project-split-core-lints-a | pending | std-project-split-core-size-2 | unassigned | `crates/engine-project-core/src/{lib.rs items,schema,catalog,content,content_roots,persistence,input,events,scheduled_events,transforms,services,ui,gameplay2d,graphs,model_import}` docs and panics | |
| std-project-split-core-lints-b | pending | std-project-split-core-lints-a | unassigned | `crates/engine-project-core/src/` render data, document halves, kernel; step-6 marker in `crates/engine-project-core/src/lib.rs` | |
| std-project-split-ui-size-1 | pending | std-project-split-ui | unassigned | `crates/engine-project-ui/src/ui_tree/interaction.rs` (move about 650 lines) | |
| std-project-split-ui-size-2 | pending | std-project-split-ui-size-1 | unassigned | `crates/engine-project-ui/src/ui_tree/interaction*` (rest), `crates/engine-project-ui/src/localization/` | |
| std-project-split-ui-size-3 | pending | std-project-split-ui | unassigned | `crates/engine-project-ui/src/ui_tree/document.rs` | |
| std-project-split-ui-size-4 | pending | std-project-split-ui | unassigned | `crates/engine-project-ui/src/ui_tree/binding.rs` | |
| std-project-split-ui-size-5 | pending | std-project-split-ui | unassigned | `crates/engine-project-ui/src/ui_tree/accessibility.rs` | |
| std-project-split-ui-size-6 | pending | std-project-split-ui | unassigned | `crates/engine-project-ui/src/ui_tree/{shaped_text,render}.rs` | |
| std-project-split-ui-size-7 | pending | std-project-split-ui | unassigned | `crates/engine-project-ui/src/ui_tree/layout.rs` | |
| std-project-split-ui-lints | pending | std-project-split-ui-size-2, std-project-split-ui-size-3, std-project-split-ui-size-4, std-project-split-ui-size-5, std-project-split-ui-size-6, std-project-split-ui-size-7 | unassigned | `crates/engine-project-ui/src/`, step-6 marker | |
| std-project-split-net-size | pending | std-project-split-net | unassigned | `crates/engine-project-net/src/networking/delta.rs` (split in half) | |
| std-project-split-net-std | pending | std-project-split-net-size | unassigned | `crates/engine-project-net/src/networking/mod.rs` split, docs, marker | |
| std-project-split-sim-size-1 | pending | std-project-split-sim | unassigned | `crates/engine-project-sim/src/simulation/physics/joints.rs` | |
| std-project-split-sim-size-2 | pending | std-project-split-sim | unassigned | `crates/engine-project-sim/src/simulation/physics/destruction.rs` | |
| std-project-split-sim-size-3 | pending | std-project-split-sim | unassigned | `crates/engine-project-sim/src/simulation/physics/ragdoll/mod.rs` | |
| std-project-split-sim-size-4 | pending | std-project-split-sim | unassigned | `crates/engine-project-sim/src/simulation/physics/vehicles.rs` | |
| std-project-split-sim-lints | pending | std-project-split-sim-size-1, std-project-split-sim-size-2, std-project-split-sim-size-3, std-project-split-sim-size-4 | unassigned | `crates/engine-project-sim/src/`, step-6 marker; the 550-tick comment in `crates/engine-project/tests/physics_destruction.rs` | |
| std-project-split-world-size-1 | pending | std-project-split-world | unassigned | `crates/engine-project-world/src/world/{terrain,foliage}/service.rs` | |
| std-project-split-world-size-2 | pending | std-project-split-world | unassigned | `crates/engine-project-world/src/world/water/service.rs` | |
| std-project-split-world-size-3 | pending | std-project-split-world | unassigned | `crates/engine-project-world/src/world/streaming/partition.rs` | |
| std-project-split-world-lints | pending | std-project-split-world-size-1, std-project-split-world-size-2, std-project-split-world-size-3 | unassigned | `crates/engine-project-world/src/`, step-6 marker | |
| std-project-split-logic-size-1 | pending | std-project-split-logic | unassigned | `crates/engine-project-logic/src/gameplay/progression.rs` (split in half) | |
| std-project-split-logic-size-2 | pending | std-project-split-logic | unassigned | `crates/engine-project-logic/src/gameplay/mod.rs`, `crates/engine-project-logic/src/scripting/runtime.rs` | |
| std-project-split-logic-lints | pending | std-project-split-logic-size-1, std-project-split-logic-size-2 | unassigned | `crates/engine-project-logic/src/`, step-6 marker | |
| std-project-split-project-size | pending | std-project-split-logic | unassigned | `crates/engine-project/src/runtime/render3d.rs`, `crates/engine-project/src/acoustics/collect.rs` | |
| std-project-split-project-lints | pending | std-project-split-project-size, std-project-split-core-lints-b, std-project-split-ui-lints, std-project-split-net-std, std-project-split-sim-lints, std-project-split-world-lints, std-project-split-logic-lints | unassigned | `crates/engine-project/src/`, step-6 marker; `crates/engine-project/tests/` grouped into one binary per area (`crates/engine-project/tests/<area>/main.rs`, `git mv`) | |
| std-render-pipeline-frame | done | std-render-pipeline-errors | unassigned | `crates/engine-render-pipeline/src/pipeline.rs` (view path: `render_view_with_visibility` and its helpers) and new `src/pipeline/view*.rs`, options structs in `src/pipeline.rs` and `src/feature.rs` | #32 (merged `c373302`) |
| std-render-pipeline-frame-moves | pending | std-render-pipeline-frame | unassigned | `crates/engine-render-pipeline/src/pipeline.rs` (remaining code), `src/feature.rs` and their new submodules |  |
| std-render-pipeline-passes | done | std-render-pipeline-errors | unassigned | `crates/engine-render-pipeline/src/builtin/mesh.rs`, `src/post/gpu.rs` and their new submodules, added in #39: `crates/engine-render-pipeline/src/builtin/passes.rs`, `crates/engine-render-pipeline/src/builtin/ssr.rs` | #39 (merged `41a7a66`) |
| std-render-pipeline-passes-lighting | done | std-render-pipeline-errors | unassigned | `crates/engine-render-pipeline/src/lighting.rs`, `src/particles/mod.rs` and their new submodules | #38 (merged `6bac950`) |
| std-render-shaders | pending | std-render-pipeline-passes-lighting | unassigned | `crates/engine-render-pipeline/src/wgsl/*.wgsl`, `src/sprite_lighting/*.wgsl`, `src/shader.rs`, inline WGSL in `src/particles/`, shader validation tests |  |
| std-render-pipeline-lints | pending | std-render-pipeline-frame-moves, std-render-pipeline-passes, std-render-pipeline-passes-lighting, std-render-shaders | unassigned | `crates/engine-render-pipeline/` (docs, panics, `src/lib.rs` deny marker, remaining oversize files such as `atmosphere/`) |  |
| std-render-base | pending | std-foundations-core | unassigned | `crates/engine-render/`, `crates/engine-render-wgpu/` | |
| std-render-rt | pending | std-foundations-core | unassigned | `crates/engine-render-rt/` | |
| std-render-post-hiz | done | std-foundations-core | unassigned | `crates/engine-render-post-effects/`, `crates/engine-render-hiz/` | #37 (merged `cf32348`) |
| std-render-world | done | std-foundations-core | unassigned | `crates/engine-world-render/` | #35 (merged `ff18951`) |
| std-render-ui-physics | pending | std-foundations-core | unassigned | `crates/engine-ui-render/`, `crates/engine-physics-render/` | |
| std-desktop-errors | pending | std-foundations-core, std-project-split-project-lints, thread-affinity, simd-baseline | unassigned | `crates/engine-desktop/` (library modules' `anyhow` -> `thiserror`; `src/runner.rs` boundary conversion) | |
| std-desktop-renderer-split | pending | std-desktop-errors | unassigned | `crates/engine-desktop/src/renderer/mod.rs` (first part and the `super_resolve` options struct) and its new submodules; not `renderer/rt.rs` or `renderer/sprite.rs` |  |
| std-desktop-renderer-split-moves | pending | std-desktop-renderer-split | unassigned | `crates/engine-desktop/src/renderer/mod.rs` (remaining code) and its new submodules; not `renderer/rt.rs` or `renderer/sprite.rs` |  |
| std-desktop-rt-runner-split | pending | std-desktop-errors | unassigned | `crates/engine-desktop/src/renderer/rt.rs`, `crates/engine-desktop/src/renderer/sprite.rs` and their new submodules (`renderer/rt/`, `renderer/sprite/`) |  |
| std-desktop-runner-split | pending | std-desktop-errors | unassigned | `crates/engine-desktop/src/runner.rs`, `src/accessibility.rs`, any other file or function over the limits in `crates/engine-desktop/src/` outside `renderer/`, and their new submodules |  |
| std-desktop-lints | pending | std-desktop-renderer-split-moves, std-desktop-rt-runner-split, std-desktop-runner-split | unassigned | `crates/engine-desktop/` (docs, panics, crate-root deny marker) |  |
| std-editor | pending | std-desktop-errors, std-project-split-project-lints, std-foundations-leaves, std-foundations-graph | unassigned | `crates/engine-editor/` | |
| std-tooling | pending | std-desktop-errors, std-editor, std-project-split-project-lints, thread-affinity, simd-baseline, std-foundations-leaves | unassigned | `crates/engine-tooling/` | |
| std-mcp-split | pending | std-foundations-leaves, std-foundations-core, std-foundations-graph, std-project-split-project-lints, acoustics-cathedral | unassigned | `crates/engine-mcp/src/tools/` | |
| std-mcp-lints | pending | std-mcp-split | unassigned | `crates/engine-mcp/` (docs, panics, crate-root deny marker) | |
| std-sim-physics | done | std-foundations-core | unassigned | `crates/engine-physics/`, `crates/engine-xpbd/` | #44 (merged `f679723`) |
| std-sim-fluids-destruction | done | std-foundations-core | unassigned | `crates/engine-fluids/`, `crates/engine-destruction/` | #47 (merged `0b2031f`) |
| std-sim-navigation | done | std-foundations-core | unassigned | `crates/engine-navigation/` | #45 (merged `c153ec2`) |
| std-sim-ai-size | done | std-foundations-core, std-foundations-graph | unassigned | `crates/engine-ai/src/state_tree/exec.rs`, `src/state_tree/compile.rs`, `src/behavior_tree/exec.rs` and their new submodules | #40 (merged `14d97b5`) |
| std-sim-ai | pending | std-sim-ai-size | unassigned | `crates/engine-ai/` (docs, panics, types, crate-root deny marker) |  |
| std-sim-gameplay-size | done | std-foundations-core, std-foundations-graph | unassigned | `crates/engine-gameplay/src/ability/system.rs`, `src/ability/abilities.rs`, `src/dialogue.rs` and their new submodules | #41 (merged `fb476a1`) |
| std-sim-gameplay | pending | std-sim-gameplay-size | unassigned | `crates/engine-gameplay/` (docs, panics, types, crate-root deny marker) |  |
| std-sim-animation-sequencer | done | std-foundations-core, std-foundations-graph | unassigned | `crates/engine-animation/`, `crates/engine-sequencer/` | #43 (merged `cdcce15`) |
| std-sim-script-size | done | std-foundations-core, std-foundations-graph | unassigned | `crates/engine-script/src/graph/compile.rs`, `src/graph/vm.rs` (dispatch match), `src/text/instance.rs` and their new submodules | #42 (merged `9f10d36`) |
| std-sim-script | pending | std-sim-script-size | unassigned | `crates/engine-script/` (docs, panics, types, crate-root deny marker) |  |
| std-sim-terrain | done | std-foundations-core | unassigned | `crates/engine-terrain/`, `crates/engine-foliage/`, `crates/engine-water/` | #46 (merged `afddbde`) |
| std-sim-procedural | done | std-foundations-core | unassigned | `crates/engine-pcg/`, `crates/engine-tilemap/` | #48 (merged `e22b159`) |
| std-sim-lod-ml | done | std-foundations-core | unassigned | `crates/engine-mesh-lod/`, `crates/engine-ml/` | #49 (merged `f0f2c4c`) |
| sim-ragdoll-joint-limits | pending | std-sim-physics | unassigned | `crates/engine-project/src/simulation/physics/ragdoll/` (`build.rs` joint limit softness and solver settings, `api.rs` and `component.rs` only where joint setup needs it), `crates/engine-project/tests/physics_ragdoll.rs` (the spine bound assertion), `docs/physics-ragdoll.md` (the documented bound) | |
| std-audio-core | pending | std-foundations-core | unassigned | `crates/engine-audio/` (incl. `README.md`) | |
| std-audio-acoustics | pending | std-foundations-core, acoustics-sweep | unassigned | `crates/engine-acoustics/` (incl. `tests/`, `README.md`) | |
| std-audio-acoustics-gpu | pending | std-audio-acoustics | unassigned | `crates/engine-acoustics-gpu/` | |
| std-audio-voice-video | pending | std-foundations-core | unassigned | `crates/engine-voice-audio/`, `crates/engine-video/` | |
| std-net-core | pending | std-foundations-core | unassigned | `crates/engine-network/`, `crates/engine-net-quic/` | |
| std-net-nat-voice | pending | std-foundations-core | unassigned | `crates/engine-net-nat/`, `crates/engine-net-voice/` | |
| std-net-replication | pending | std-foundations-core | unassigned | `crates/engine-net-replication/`, `crates/engine-net-predict/` | |
| std-online-size-lobby | pending | std-foundations-core | unassigned | `crates/engine-online/src/lobby.rs`, `src/matchmaking.rs` and their new submodules |  |
| std-online-size-token | pending | std-foundations-core | unassigned | `crates/engine-online/src/token.rs`, `src/service.rs`, `src/protocol.rs` and their new submodules |  |
| std-online | pending | std-online-size-lobby, std-online-size-token | unassigned | `crates/engine-online/` (docs, panics, types, crate-root deny marker) |  |
| std-steam | pending | std-net-core | unassigned | `crates/engine-steam/` | |
| std-locale-text | pending | std-foundations-core | unassigned | `crates/engine-locale/`, `crates/engine-text/` | |
| std-assets-streaming | pending | std-foundations-core | unassigned | `crates/engine-assets/`, `crates/engine-streaming/` | |
| std-xr | pending | std-foundations-core | unassigned | `crates/engine-xr/` | |
| std-dlss | pending | std-foundations-core | unassigned | `crates/engine-dlss/` | |
| std-errors-contract | pending | platform-closeout, simd-baseline, render-pipelining-thread, std-foundations-leaves, std-foundations-graph, std-foundations-core, std-project-split-project-lints, std-render-pipeline-lints, std-render-shaders, std-render-base, std-render-rt, std-render-post-hiz, std-render-world, std-render-ui-physics, std-desktop-lints, std-editor, std-tooling, std-mcp-lints, std-sim-physics, std-sim-fluids-destruction, std-sim-navigation, std-sim-ai, std-sim-gameplay, std-sim-animation-sequencer, std-sim-script, std-sim-terrain, std-sim-procedural, std-sim-lod-ml, std-audio-core, std-audio-acoustics, std-audio-acoustics-gpu, std-audio-voice-video, std-net-core, std-net-nat-voice, std-net-replication, std-online, std-steam, std-locale-text, std-assets-streaming, std-xr, std-dlss | unassigned | `crates/engine-core/` (alias, re-export, `engine_typed_result` cfg, expand bridge), `Cargo.toml` `[workspace.lints.rust]` (removes the check-cfg), `crates/engine/src/lib.rs` (re-export), `scripts/ci/check-typed-result.sh`, the typed-result job in `.github/workflows/ci.yml`, `templates/game/`, `examples/`, `docs/using-the-engine.md`, `docs/architecture.md`, `docs/profiling.md`, `README.md` (game-code sample) | |
| std-perf-render | pending | std-render-pipeline-lints, std-render-post-hiz | unassigned | `crates/engine-render-pipeline/benches/` and the per-frame paths it measures, allocation counter (dev/test support), `crates/engine-render-hiz/benches/`, `Cargo.toml` `[workspace.dependencies]` (bench harness) | |
| std-perf-extraction-profile | pending | std-perf-render, std-project-split-project-lints | unassigned | `benches/` in the crate that holds runtime extraction after the split, `Cargo.toml` `[profile.release]` | |
| simd-baseline | in review | thread-affinity, std-errors-core | unassigned (user decision: x86-64-v3 required) | `.cargo/config.toml` (x86_64 targets), `templates/game/.cargo/config.toml` (new), `crates/engine-cpu/` (CPU check and baseline guard test), `crates/engine-tooling/src/compiler/`, the engine CLI `main` and the `engine-desktop` runner entry (CPU check call), `.github/workflows/ci.yml`, `.github/workflows/release.yml`, `scripts/ci/check-typed-result.sh`, `scripts/ci/rustflags.sh` (new), `docs/building.md`, `docs/platforms.md`, `docs/desktop-packaging.md`, `docs/threading.md`, `scripts/ci/check-template.sh` (accepted extension) | #31 |
| macos-signing | owner-deferred | platform-closeout, simd-baseline, std-tooling | user (certificate), then unassigned | `.github/workflows/release.yml`, `crates/engine-tooling/src/packaging/macos.rs`, `docs/desktop-packaging.md`, `docs/steam.md` |  |
| hw-verification | owner-deferred | pending-gate, steam-input-workshop | user (devices, must be present), root records | `docs/hardware-verification.md` (new; the only file written) |  |
| editor-open-project | pending | std-editor, std-tooling, std-project-split-core-lints-b | unassigned (optional) | `crates/engine-editor/src/portable/` (`launcher.rs` new), `crates/engine-editor/src/lib.rs`, `crates/engine-editor/Cargo.toml`, `crates/engine-tooling/src/cli/editor.rs`, the user-data accessor in the project crate's persistence module, `Cargo.toml` `[workspace.dependencies]` (`rfd`), `docs/editor.md`, `docs/portable-editor.md`, `docs/commands.md` | |
| render-pipelining-baseline | pending | std-desktop-lints | unassigned (user priority) | `crates/engine-desktop/src/runner.rs` (per-frame timing instrumentation only), `docs/profiling.md`, `docs/decisions/` (render-pipelining design record) | |
| render-pipelining-core-split | done | std-foundations-core, std-foundations-leaves | unassigned (user priority) | `crates/engine-core/src/app.rs`, `crates/engine-core/tests/`, `crates/engine-ecs/` (only if `RenderWorld` or system-param types need a `Send`/ownership change), `docs/architecture.md` (ECS Lifecycle section: `### Lifecycle` under "ECS and the scheduling model" only), added in #33: `crates/engine-core/src/lib.rs`, `crates/engine-core/src/profile.rs` | #33 (merged `17226ef`) |
| render-pipelining-thread | pending | render-pipelining-baseline, render-pipelining-core-split, std-render-pipeline-lints, std-project-split-project-lints, thread-affinity | unassigned (user priority) | `crates/engine-desktop/src/runner.rs`, `src/renderer/`, `src/pacing.rs`, `src/interpolation.rs`, `src/dlss.rs`, the project crate's `runtime/retained.rs`, `crates/engine-cpu/` (render-thread placement), `docs/rendering-architecture.md`, `docs/threading.md`, `docs/profiling.md` | |
| video-sprite-streams | pending | platform-services, std-project-split-project-lints, std-render-pipeline-lints, std-audio-voice-video | unassigned | the project crate's video adapter and 2D sprite extraction, `crates/engine-render-pipeline/src/streams.rs` and the sprite path, `crates/engine-video/` (only for a 2D entry point), `docs/video.md` | |
| dlss-fg-presentation | pending | render-pipelining-thread, std-dlss, render-round2 | unassigned | `crates/engine-dlss/` (frame-generation lifetime), `crates/engine-desktop/src/dlss.rs`, `src/renderer/framegen.rs`, `src/pacing.rs`, `docs/dlss.md` | |
| dlss-fg-context-params | pending | dlss-fg-presentation | unassigned | `crates/engine-dlss/` (FG-only context, evaluate parameters), `crates/engine-desktop/src/dlss.rs`, `src/renderer/framegen.rs`, `src/renderer/hdr.rs`, `docs/dlss.md`, `docs/rendering-hdr-output.md` | |
| dlss-linux-iq-validation | pending | dlss-fg-context-params, std-tooling | unassigned (needs user hardware) | `crates/engine-dlss/` (Linux runtime lookup), `crates/engine-tooling/src/packaging/appimage.rs` and `archive.rs` (Linux FG runtime bundling), `crates/engine-desktop/tests/` (image-quality captures), `docs/dlss.md` | |
| dlss5-neural | blocked (no NVIDIA neural-rendering SDK or runtime access; user confirmed 2026-10-24) | dlss-linux-iq-validation | user (access) | `crates/engine-dlss/` | |
| fx-atmosphere-luts | pending | render-pipelining-thread, std-render-pipeline-lints, std-render-shaders, std-project-split-project-lints, render-round2 | unassigned | `crates/engine-render-pipeline/src/atmosphere/`, atmosphere WGSL in `src/wgsl/`, `crates/engine-desktop/src/renderer/atmosphere.rs`, `docs/rendering-atmosphere.md` | |
| fx-atmosphere-integration | pending | fx-atmosphere-luts | unassigned | `crates/engine-render-pipeline/src/atmosphere/`, `src/lighting.rs`, `src/lights.rs`, `src/wgsl/lighting.wgsl` (ambient, IBL and reflection terms), `src/builtin/mesh.rs` (transparent pass), `crates/engine-desktop/src/renderer/atmosphere.rs`, `docs/rendering-atmosphere.md` | |
| fx-fog-froxel | pending | render-pipelining-thread, std-render-pipeline-lints, std-render-shaders, std-project-split-project-lints, render-round2 | unassigned | `crates/engine-render-pipeline/src/fog/`, fog WGSL in `src/wgsl/`, `crates/engine-desktop/src/renderer/fog.rs`, `docs/rendering-fog.md` | |
| fx-fog-volumes-transparency | pending | fx-fog-froxel, fx-atmosphere-integration, std-render-world | unassigned | `crates/engine-render-pipeline/src/fog/`, `src/builtin/mesh.rs` (transparent pass), `crates/engine-world-render/src/water/` (water-surface and underwater shading), the project crate's fog-volume component and extraction, `crates/engine-desktop/src/renderer/fog.rs`, `docs/rendering-fog.md` | |
| fx-clouds-lighting | pending | fx-atmosphere-luts, fx-atmosphere-integration | unassigned | `crates/engine-render-pipeline/src/clouds/`, `src/wgsl/clouds.wgsl`, `src/shadows.rs` and `src/wgsl/shadow.wgsl` (ground cloud shadows), `src/wgsl/lighting.wgsl` (cloud-shadow term), `crates/engine-desktop/src/renderer/clouds.rs`, `docs/rendering-clouds.md` | |
| fx-clouds-temporal-weather | pending | fx-clouds-lighting | unassigned | `crates/engine-render-pipeline/src/clouds/`, the project crate's weather authoring, `crates/engine-desktop/src/renderer/clouds.rs`, `docs/rendering-clouds.md` | |
| fx-particles-gpu-pools | pending | render-pipelining-thread, std-render-pipeline-lints, std-render-shaders, std-project-split-project-lints, render-round2 | unassigned | `crates/engine-render-pipeline/src/particles/`, the project crate's `particles.rs` and `runtime/render3d.rs`, `crates/engine-desktop/src/renderer/particles.rs`, `docs/rendering-particles.md` | |
| fx-particles-shading | pending | fx-particles-gpu-pools | unassigned | `crates/engine-render-pipeline/src/particles/`, the project crate's `particles.rs` (texture and lighting authoring), `crates/engine-desktop/src/renderer/particles.rs`, `docs/rendering-particles.md` | |
| fx-decals-material-response | pending | render-pipelining-thread, std-render-pipeline-lints, std-render-shaders, std-project-split-project-lints, render-round2, fx-fog-volumes-transparency | unassigned | `crates/engine-render-pipeline/src/decals/`, `src/wgsl/decals.wgsl`, `src/targets.rs` (normal/roughness attachment for the pre-pass option), `src/builtin/mesh.rs` and `src/wgsl/mesh.wgsl` (forward-shading option), `crates/engine-desktop/src/renderer/decals.rs`, `docs/rendering-decals.md` | |
| standards-batch-0 | done | none | Claude root | `Cargo.toml`, `crates/*/Cargo.toml`, `deny.toml`, `.github/workflows/ci.yml`, `docs/coding-standards.md`, `docs/testing.md` | #15 (merged `bb113e2`) |
| std-errors-core | done | standards-batch-0 | Claude root | `crates/engine-core/`, `Cargo.toml` `[workspace.dependencies]` (`thiserror`) and `[workspace.lints.rust]` (check-cfg `engine_typed_result`), `scripts/ci/check-typed-result.sh`, `scripts/ci/check-anyhow-reexport.sh`, the typed-result job in `.github/workflows/ci.yml`, `docs/coding-standards.md` (Errors section) | #19 (merged `6e9859b`) |
| acoustics-cathedral | done | advanced-engine, standards-batch-0 | Claude root (implementer leaf, fix round) | `crates/engine-audio`, `crates/engine-acoustics`, `crates/engine-acoustics-gpu`, `crates/engine-project/src/acoustics*`, `crates/engine-project/tests/acoustics.rs`, `crates/engine-mcp/{src/tools,tests}/acoustics.rs`, `docs/acoustics.md`, `docs/mcp.md`, `docs/spatial-audio-design.md` | #18 (merged `ce268cc`) |
| acoustics-sweep | done | acoustics-cathedral | Claude root | `crates/engine-acoustics/tests/sweep.rs`, `docs/acoustics.md` | #21 (merged `7849027`) |
| platform-closeout | done | steam-packaging, packaging-release | Claude root | `README.md`, `docs/platforms.md`, `docs/building.md`, `docs/steam.md` | #17 (merged `442b920`) |
| std-foundations-leaves | done | std-errors-core | Claude root (implementer leaf) | `crates/engine-ecs/`, `crates/engine-log/`, `crates/engine-platform/`, `crates/engine-editor-settings/` | #25 (merged `265ff72`) |
| std-foundations-graph | done | std-errors-core | Claude root (implementer leaf) | `crates/engine-graph/`, `crates/engine-material-graph/`, `crates/engine-editor-graph/`, `crates/engine-ai/src/blackboard.rs` (one `_` arm in `BbValue::from_json` only), `docs/ai-graphs.md` (graph-kind notes), `docs/editor-graph.md` | #26 (merged `d873830`) |
| std-foundations-core | done | std-errors-core | Claude root (implementer leaf) | `crates/engine-core/`, `crates/engine/` (`src/lib.rs` deny marker and doctest), `docs/coding-standards.md` (crate procedure section; only this node edits that section) | #27 (merged `b54af1e`) |
| thread-affinity | done | pending-gate | Claude root (implementer leaf) | new crate `crates/engine-cpu/`, `Cargo.toml` (members, `[workspace.dependencies]` `bevy_tasks` line), `crates/engine-project/src/threading.rs` and the pool set-up in `crates/engine-project/src/runtime/`, the `threads` field in the project schema and player settings, `docs/threading.md` (new), `docs/project-format.md`, `docs/architecture.md` (Layers table row, executor paragraph of "ECS and the scheduling model"), `docs/README.md`, `docs/coding-standards.md` (unsafe crate list) | #20 (merged `99c3be9`) |
| std-render-pipeline-errors | done | std-foundations-core | unassigned | `crates/engine-render-pipeline/` (`Cargo.toml`, new `src/error.rs`, `anyhow` call sites across `src/`) | #29 (merged `977fa17`) |
| std-project-split-decision | done | std-errors-core, thread-affinity | unassigned (architect) | `docs/decisions/` (new decision record), `docs/architecture.md` (Layers table: crate layout) | #30 (merged `790480f`) |
| expansion-baseline | done | none | Codex root (historical) | workspace baseline, `examples/` | pre-rule (`887848b`) |
| advanced-engine | done | expansion-baseline | Codex/Claude roots (historical) | `crates/engine-render*`, `engine-navigation`, `engine-network`, `engine-acoustics*`, `engine-audio`, `engine-dlss` | pre-rule (`4e818ef`) |
| parity-wave | done | advanced-engine | Claude parity managers (historical) | `crates/engine-net-*`, `engine-online`, `engine-physics`, `engine-xpbd`, `engine-render-rt`, `engine-ai`, others | pre-rule (`91b961c`) |
| world-suite | done | expansion-baseline | external World manager (historical) | `crates/engine-{tilemap,pcg,streaming,terrain,foliage,water,world-render}` | pre-rule (`598e395`) |
| ai-gameplay-scripting | done | parity-wave | Claude root | `crates/engine-{ai,gameplay,script,graph}` | pre-rule (`d10b6a9`) |
| audio-anim-editor | done | parity-wave | Claude root | `crates/engine-{audio,animation,editor,editor-graph,editor-settings,sequencer,voice-audio}` | pre-rule (`7fc0c85`) |
| platform-services | done | audio-anim-editor | Claude root | `crates/engine-{xr,ml,video,online}` | pre-rule (`2bdf9bb`) |
| render-round2 | done | world-suite, parity-wave | Claude root | `crates/engine-render-*`, `engine-material-graph`, `engine-mesh-lod`, `engine-world-render` | pre-rule (`c0ab566`) |
| pending-gate | done | world-suite, ai-gameplay-scripting, audio-anim-editor, platform-services, render-round2 | Claude root | workspace | pre-rule (gate on `c0ab566`) |
| engine-facade | done | pending-gate | Claude root | `crates/engine`, `crates/engine-tooling/src/compiler/`, `templates/game/` | pre-rule (`d463fe2`, tag `v0.1.0`) |
| ci-all-platforms | done | engine-facade | Claude root | `.github/workflows/ci.yml`, `scripts/ci/` | pre-rule (#2, #4, #5) |
| platform-runtime | done | ci-all-platforms | Claude root | `crates/engine-project/src/persistence/`, `crates/engine-video/`, `crates/engine-tooling/src/runtime_entry.rs` | #6 (merged `b365316`) |
| packaging-release | done | platform-runtime | Claude root | `crates/engine-tooling/src/packaging/`, `.github/workflows/release.yml`, `scripts/package/` | pre-rule (#7, #8, #10, #13) |
| steam-core | done | engine-facade | Claude root | `crates/engine-steam/`, `crates/engine-project/src/persistence/` | pre-rule (`f9d4843`) |
| steam-net-lobbies | done | steam-core | Claude root | `crates/engine-steam/`, `crates/engine-network/` | pre-rule (`2a09345`) |
| steam-input-workshop | done | steam-core | Claude root | `crates/engine-steam/`, `crates/engine-project/src/content_roots*` | pre-rule (`c9deabf`) |
| steam-packaging | done | steam-net-lobbies, steam-input-workshop, packaging-release | Claude root | `crates/engine`, `crates/engine-tooling/src/packaging/steam.rs`, `crates/engine-mcp/src/tools/` | #14 (merged `6990336`; Windows parts `a6982c6`) |
| runtime-perf | done | pending-gate | Claude root | `crates/engine-project/src/runtime/`, `crates/engine-project/src/rendering3d.rs` | pre-rule (`3a768de`, #11, #12) |
| plan-node-per-pr | done | none | unrecorded (retroactive) | `docs/plans/engine-roadmap.md`, `docs/plans/check_roadmap.py` | #23 (merged `5a741e5`) |
| plan-roadmap-sync-1 | done | none | unrecorded (retroactive) | `docs/plans/engine-roadmap.md` | #34 (merged `9c28695`) |
| deps-rustix-advisory | done | none | unrecorded (retroactive) | `Cargo.lock` | #22 (merged `9297540`) |
| test-tooling-etxtbsy | done | none | unrecorded (retroactive) | `crates/engine-tooling/tests/native_compiler.rs`, `crates/engine-tooling/tests/git_engine.rs` | #24 (merged `92ad295`) |
| test-replication-queue-flake | done | none | unrecorded (retroactive) | `crates/engine-network/tests/replication.rs`, `crates/engine-network/tests/secure.rs` | #28 (merged `63102be`) |
| ci-timing-flakes | done | none | unrecorded (retroactive) | `crates/engine-acoustics/tests/service.rs`, `crates/engine-online/tests/common/mod.rs`, `crates/engine-online/tests/e2e.rs`, `crates/engine-tooling/src/compiler/process.rs`, `crates/engine-tooling/tests/native_compiler.rs`, `docs/spatial-audio-design.md` | #50 (merged `2309771`) |
| test-ragdoll-limit-measure | done | none | unrecorded (retroactive) | `crates/engine-project/tests/physics_ragdoll.rs` | #51 (merged `b9050ca`) |
| plan-roadmap-sync-2 | in progress | none | unrecorded (retroactive) | `docs/plans/engine-roadmap.md` | draft to open (branch `docs/roadmap-sync-2`) |
| ci-release-train | in review | none | Claude root | `.github/workflows/ci.yml`, `.github/workflows/release.yml`, `docs/testing.md` | #52 |

User decisions recorded 2026-12-20: refactors go first, so every feature node that
touches a crate depends on the `std-*` node that owns that crate; render-pipelining is a
user priority (its group sits off the end of the standards chains and ahead of
`std-errors-contract`); the `x86-64-v3` baseline (`simd-baseline`) is required to ship;
`hw-verification` needs the user present; `macos-signing` needs an Apple Developer ID
certificate; parallel implementers are allowed; the v0.2.0 breaking boundary (removing
`engine_core::anyhow`, adding `#[non_exhaustive]`) is approved; `rfd` is allowed for the
editor's native file dialog; build directories live at
`F:/Build-Targets/<checkout-or-task-id>`; `thread-affinity` `auto` is the default mode;
`hw-verification` and `macos-signing` are owner-deferred (no node depends on either, so
no edge had to be dropped and no dependent had to be deferred with them).

Recorded exceptions to refactors first: `thread-affinity` (asked for directly) writes
`engine-project` and `engine-cpu` before `std-project-split`; `simd-baseline` writes
`crates/engine-tooling/src/compiler/` and the desktop runner entry before
`std-desktop-errors` and `std-tooling`; `acoustics-sweep` ran before `std-audio-acoustics`
(only a new test file and a docs table), which now depends on it.

Hotfix outside the graph: PR #22 (`fix/rustix-1.1.6`, a `Cargo.lock` pin) is not a
roadmap node; it merged as `9297540`, so `thread-affinity` drops its duplicate rustix pin
commit `3b62dc9` when it rebases. PR #24 (`fix/tooling-test-etxtbsy`, test-only) retries
ETXTBSY when tests run freshly built executables; it touches
`crates/engine-tooling/tests/git_engine.rs` and `native_compiler.rs` inside
`std-tooling`'s paths and merged as `92ad295` (2026-12-20 11:34Z), so `std-tooling` starts
from it and keeps its retry helper.

Housekeeping done 2026-12-20: 34 local branches whose work was on `main` (merged or
patch-equal) were deleted; kept `codex/ai-scripting` (2 unique commits, superseded V0
WIP) and `claude/parity-platform-services-video` (integrated as `2bdf9bb` in rewritten
form). The untracked root files `PACKAGE.txt`, `run.sh`, `runtime` (U+F00D suffix) and
`generation.json` were deleted from the main checkout (audit F11 stray files resolved).

## Groups

Feature or epic headings for orchestration and rollups. A group has no PR and no edges
and is `done` when all its nodes are done. Group names reuse the old coarse node IDs, so
links to them still resolve; member nodes carry the old ID as an alias.

| Group | Status | Nodes | Note |
| --- | --- | --- | --- |
| `std-foundations` | done | `std-foundations-leaves`, `std-foundations-graph`, `std-foundations-core` | Old node `std-foundations` (standards batch 3f) in the three user-settled packages. Preferred merge order leaves, graph, core (not an edge: changes are additive across packages per the audit). Integration gate before root marks the group done: with all three markers on `main`, `bash scripts/ci/check-typed-result.sh` lists all 9 crates, and `cargo test --workspace --locked` and `cargo clippy --workspace --all-targets --locked -- -D warnings` pass. All three merged: PRs #25, #26 and #27. |
| `std-render` | open | `std-render-pipeline-errors`, `std-render-pipeline-frame`, `std-render-pipeline-frame-moves`, `std-render-pipeline-passes`, `std-render-pipeline-passes-lighting`, `std-render-shaders`, `std-render-pipeline-lints`, `std-render-base`, `std-render-rt`, `std-render-post-hiz`, `std-render-world`, `std-render-ui-physics` | Old node `std-render` (batch 3a). Render-pipeline chain: errors -> {frame -> frame-moves, passes, passes-lighting -> shaders} -> lints; the other crates run in parallel. Outside dependents that need "the render pipeline refactored" point at `std-render-pipeline-lints`. |
| `std-desktop-tooling` | open | `std-desktop-errors`, `std-desktop-renderer-split`, `std-desktop-renderer-split-moves`, `std-desktop-rt-runner-split`, `std-desktop-runner-split`, `std-desktop-lints`, `std-editor`, `std-tooling`, `std-mcp-split`, `std-mcp-lints` | Old node `std-desktop-tooling` (batch 3b). The final desktop node is `std-desktop-lints`. |
| `std-simulation` | open | `std-sim-physics`, `std-sim-fluids-destruction`, `std-sim-navigation`, `std-sim-ai-size`, `std-sim-ai`, `std-sim-gameplay-size`, `std-sim-gameplay`, `std-sim-animation-sequencer`, `std-sim-script-size`, `std-sim-script`, `std-sim-terrain`, `std-sim-procedural`, `std-sim-lod-ml` | Old node `std-simulation` (batch 3c); all 17 crates covered; parallel except each `-size` node before its crate's lints node. |
| `std-audio` | open | `std-audio-core`, `std-audio-acoustics`, `std-audio-acoustics-gpu`, `std-audio-voice-video` | Old node `std-audio` (batch 3d). |
| `std-network-platform` | open | `std-net-core`, `std-net-nat-voice`, `std-net-replication`, `std-online-size-lobby`, `std-online-size-token`, `std-online`, `std-steam`, `std-locale-text`, `std-assets-streaming`, `std-xr`, `std-dlss` | Old node `std-network-platform` (batch 3e); all 14 crates covered. |
| `std-project-split` | open | `std-project-split-seams-paths`, `std-project-split-seams-kernel`, `std-project-split-seams-docs-world`, `std-project-split-seams-docs-ui`, `std-project-split-core`, `std-project-split-ui`, `std-project-split-net`, `std-project-split-sim`, `std-project-split-world`, `std-project-split-logic`, `std-project-split-core-size-1`, `std-project-split-core-size-2`, `std-project-split-core-lints-a`, `std-project-split-core-lints-b`, `std-project-split-ui-size-1`, `std-project-split-ui-size-2`, `std-project-split-ui-size-3`, `std-project-split-ui-size-4`, `std-project-split-ui-size-5`, `std-project-split-ui-size-6`, `std-project-split-ui-size-7`, `std-project-split-ui-lints`, `std-project-split-net-size`, `std-project-split-net-std`, `std-project-split-sim-size-1`, `std-project-split-sim-size-2`, `std-project-split-sim-size-3`, `std-project-split-sim-size-4`, `std-project-split-sim-lints`, `std-project-split-world-size-1`, `std-project-split-world-size-2`, `std-project-split-world-size-3`, `std-project-split-world-lints`, `std-project-split-logic-size-1`, `std-project-split-logic-size-2`, `std-project-split-logic-lints`, `std-project-split-project-size`, `std-project-split-project-lints` | Old placeholder node `std-project-split` (audit batch 2, F2c), refined 2026-12-21 from the appendix of [the decision record](../decisions/engine-project-split.md): phase 1 seams (seams-paths -> seams-kernel -> seams-docs-world -> seams-docs-ui), phase 2 extraction chain (core -> ui -> net -> sim -> world -> logic, serial; the phase-2 gate runs in net), phase 3 per-crate size and lints nodes. About 41,500 counted lines in 38 nodes. Dependents that need the whole split point at `std-project-split-project-lints`. |
| `std-perf` | open | `std-perf-render`, `std-perf-extraction-profile` | Old node `std-perf` (audit batch 4). |
| `render-pipelining` | open | `render-pipelining-baseline`, `render-pipelining-core-split`, `render-pipelining-thread` | User priority (2026-12-20). Baseline and core-split run in parallel; thread joins them. See [the group intro](#render-pipelining-group-intro). |
| `dlss-completion` | open | `dlss-fg-presentation`, `dlss-fg-context-params`, `dlss-linux-iq-validation`, `dlss5-neural` | Old coarse node `dlss-completion`: a serial chain on `engine-dlss` and the desktop DLSS paths. Ray Reconstruction is unrefined (see [unrefined items](#unrefined-roadmap-items)). Every RTX 5080 result is a local run with the user present. |
| `render-effects-followups` | open | `fx-atmosphere-luts`, `fx-atmosphere-integration`, `fx-fog-froxel`, `fx-fog-volumes-transparency`, `fx-clouds-lighting`, `fx-clouds-temporal-weather`, `fx-particles-gpu-pools`, `fx-particles-shading`, `fx-decals-material-response` | Old coarse node re-planned one effect at a time, as its acceptance text asked; large effects split into two serial PRs. Chains: atmosphere LUTs -> atmosphere integration -> clouds (transmittance LUT, `src/wgsl/lighting.wgsl`); fog froxel -> fog volumes (after atmosphere integration: shared transparent pass `src/builtin/mesh.rs`) -> decals (forward-shading option writes the same `mesh.rs`); particles on their own. Every node carries both old checks: per-effect GPU readback tests in `gpu_*` style, and no performance claim without a `std-perf` benchmark. |
| `platform-shipping` | open | `platform-closeout`, `simd-baseline` | Ship readiness: docs close-out (done) and the x86-64-v3 baseline, which waits for the `train/v0.2.0` release train (node `ci-release-train`). |
| `owner-deferred` | open | `macos-signing`, `hw-verification` | Deferred by the owner 2026-12-20: macOS Developer ID signing (no certificate) and the user-present hardware checks. No node depends on them, so they block neither other nodes nor roadmap completion; the group stays open until the owner reinstates them (status back to pending). |
| `acoustics` | done | `acoustics-cathedral`, `acoustics-sweep` | PRs #18 and #21. |
| `plan-maintenance` | open | `plan-node-per-pr`, `plan-roadmap-sync-1`, `plan-roadmap-sync-2` | Retroactive nodes for the roadmap's own sync PRs (#23 migration, #34 sync, this sync). Done when the sync PR merges. |
| `ci-hygiene` | open | `deps-rustix-advisory`, `test-tooling-etxtbsy`, `test-replication-queue-flake`, `ci-timing-flakes`, `test-ragdoll-limit-measure`, `ci-release-train` | Retroactive nodes for the CI and test fixes #22, #24, #28, #50 and #51 (not roadmap work, but each merged PR maps to one node), plus the release-train workflow (#52, in review). Open until `ci-release-train` merges. |
| `simulation-correctness` | open | `sim-ragdoll-joint-limits` | Product follow-up to the ragdoll test fix (#51): the spine twist limit under load at rest, found by the `simd-baseline` debugger run. Pending. |
| `pre-rule-history` | done | `expansion-baseline`, `advanced-engine`, `parity-wave`, `world-suite`, `ai-gameplay-scripting`, `audio-anim-editor`, `platform-services`, `render-round2`, `pending-gate`, `engine-facade`, `ci-all-platforms`, `platform-runtime`, `packaging-release`, `steam-core`, `steam-net-lobbies`, `steam-input-workshop`, `steam-packaging`, `runtime-perf` | Work done before the node-per-PR rule, kept as done nodes (several merges or PRs each) so edges and handoff references resolve. Bodies are condensed; merge SHAs and PRs are kept. |

### render-pipelining group intro

Objective (old node `render-pipelining`): the desktop runner overlaps redraw K's
presentation work with redraw K+1's fixed ticks, so frame time approaches
max(simulation, presentation) instead of their sum. User priority (2026-12-20): the user
assumed it existed; it does not. Today `Runner::redraw`
(`engine-desktop/src/runner.rs`) runs the fixed ticks the banked time allows (each
`EngineApp::tick` runs Update, PostUpdate, Extract and Render in order), records the
sprite layer of the last two ticks (`extract_scene_sprites`), then once per presented
frame builds the scene (`extract_scene_frame`) and encodes and submits it
(`renderer.present_scene(&scene, Some(render_world))`), all on the winit main thread.
`ExtractionDelta` in `engine-project/src/runtime/retained.rs` was designed as the unit a
render thread would receive but has no consumer. The unit is a presented frame, which
can follow zero or several fixed ticks. The design is settled in
`render-pipelining-baseline`'s design record and built in `render-pipelining-core-split`
(engine-core half) and `render-pipelining-thread` (desktop half).

## Unrefined roadmap items

Not nodes: no PR, no edges, outside the PR-size check until split into PR nodes.
The former placeholder `std-project-split` was refined on 2026-12-21 into the 38 area
nodes of group `std-project-split`.

### dlss-ray-reconstruction

Part of group `dlss-completion` (old node `dlss-completion`). Ray Reconstruction fed by
`engine-render-rt` noisy lighting, with albedo, normal and roughness producers. Likely
over 1,500 lines across `engine-render-rt` (guide-buffer producers), `engine-dlss` (RR
feature and evaluate) and desktop wiring, and the producer layout is not designed; an
architect pass splits it (probably `rt-guide-buffers` then `dlss-rr-evaluate`). Carried
acceptance checks: RR GPU test on the RTX 5080; explicit unsupported error on other
hardware. Future edges: `std-render-rt` (`engine-render-rt`), `std-dlss` and
`dlss-fg-context-params` (same `engine-dlss` paths); `dlss5-neural` then also depends on
its last node.

### render-lightmap-baker

Objective (old node `render-lightmap-baker`): bake lightmaps (UV2 unwrap, atlas packing,
baking, denoising) into the existing `indirect` asset format (up to 8 RGB32F lightmaps,
`MeshLightmap` atlas regions) that the renderer already consumes. Roadmap-scale
(probably 3,000+ lines) and its home is undecided (new baker crate or `engine-tooling`).
Probable split: `lightmap-uv2-atlas` (unwrap and packing, project UV2 import),
`lightmap-bake` (GPU or CPU path-traced bake into the indirect format),
`lightmap-denoise-tooling` (denoise plus CLI/editor/MCP entry). Carried acceptance
checks: a baked scene renders within a stated error of a reference path trace; the
compaction WGSL and instance layout stay consistent (Hi-Z residual risk). Future edges:
`render-round2` (done; consumption format), `std-render-pipeline-lints`, `std-tooling`
(if the baker lives in `engine-tooling`), `std-desktop-lints` (if it touches the desktop
renderer), the `std-project-split` group (asset and UV2 import; `model_import` is in
`std-project-split-core-lints-a`).

## Dependency graph

Derived from the node table (`python docs/plans/check_roadmap.py --mermaid
docs/plans/engine-roadmap.md` prints it); the table wins on any difference.

```mermaid
graph TD
  expansion-baseline --> advanced-engine
  expansion-baseline --> world-suite
  standards-batch-0 --> std-errors-core
  advanced-engine --> acoustics-cathedral
  standards-batch-0 --> acoustics-cathedral
  advanced-engine --> parity-wave
  std-errors-core --> std-foundations-core
  std-errors-core --> std-foundations-graph
  std-errors-core --> std-foundations-leaves
  acoustics-cathedral --> acoustics-sweep
  parity-wave --> ai-gameplay-scripting
  parity-wave --> audio-anim-editor
  world-suite --> render-round2
  parity-wave --> render-round2
  std-foundations-core --> std-assets-streaming
  std-foundations-core --> std-audio-core
  std-foundations-core --> std-audio-voice-video
  std-foundations-core --> std-dlss
  std-foundations-core --> std-locale-text
  std-foundations-core --> std-net-core
  std-foundations-core --> std-net-nat-voice
  std-foundations-core --> std-net-replication
  std-foundations-core --> std-online-size-lobby
  std-foundations-core --> std-online-size-token
  std-foundations-core --> std-render-base
  std-foundations-core --> std-render-pipeline-errors
  std-foundations-core --> std-render-post-hiz
  std-foundations-core --> std-render-rt
  std-foundations-core --> std-render-ui-physics
  std-foundations-core --> std-render-world
  std-foundations-core --> std-sim-fluids-destruction
  std-foundations-core --> std-sim-lod-ml
  std-foundations-core --> std-sim-navigation
  std-foundations-core --> std-sim-physics
  std-foundations-core --> std-sim-procedural
  std-foundations-core --> std-sim-terrain
  std-foundations-core --> std-xr
  std-foundations-core --> std-sim-ai-size
  std-foundations-graph --> std-sim-ai-size
  std-foundations-core --> std-sim-animation-sequencer
  std-foundations-graph --> std-sim-animation-sequencer
  std-foundations-core --> std-sim-gameplay-size
  std-foundations-graph --> std-sim-gameplay-size
  std-foundations-core --> std-sim-script-size
  std-foundations-graph --> std-sim-script-size
  std-foundations-core --> render-pipelining-core-split
  std-foundations-leaves --> render-pipelining-core-split
  std-foundations-core --> std-audio-acoustics
  acoustics-sweep --> std-audio-acoustics
  audio-anim-editor --> platform-services
  std-net-core --> std-steam
  std-online-size-lobby --> std-online
  std-online-size-token --> std-online
  std-render-pipeline-errors --> std-render-pipeline-frame
  std-render-pipeline-errors --> std-render-pipeline-passes
  std-render-pipeline-errors --> std-render-pipeline-passes-lighting
  std-sim-physics --> sim-ragdoll-joint-limits
  std-sim-ai-size --> std-sim-ai
  std-sim-gameplay-size --> std-sim-gameplay
  std-sim-script-size --> std-sim-script
  std-audio-acoustics --> std-audio-acoustics-gpu
  world-suite --> pending-gate
  ai-gameplay-scripting --> pending-gate
  audio-anim-editor --> pending-gate
  platform-services --> pending-gate
  render-round2 --> pending-gate
  std-render-pipeline-frame --> std-render-pipeline-frame-moves
  std-render-pipeline-passes-lighting --> std-render-shaders
  pending-gate --> engine-facade
  pending-gate --> runtime-perf
  pending-gate --> thread-affinity
  std-render-pipeline-frame-moves --> std-render-pipeline-lints
  std-render-pipeline-passes --> std-render-pipeline-lints
  std-render-pipeline-passes-lighting --> std-render-pipeline-lints
  std-render-shaders --> std-render-pipeline-lints
  engine-facade --> ci-all-platforms
  engine-facade --> steam-core
  thread-affinity --> simd-baseline
  std-errors-core --> simd-baseline
  std-errors-core --> std-project-split-decision
  thread-affinity --> std-project-split-decision
  std-render-pipeline-lints --> std-perf-render
  std-render-post-hiz --> std-perf-render
  ci-all-platforms --> platform-runtime
  steam-core --> steam-input-workshop
  steam-core --> steam-net-lobbies
  std-project-split-decision --> std-project-split-seams-paths
  std-foundations-core --> std-project-split-seams-paths
  std-foundations-graph --> std-project-split-seams-paths
  acoustics-cathedral --> std-project-split-seams-paths
  thread-affinity --> std-project-split-seams-paths
  platform-runtime --> packaging-release
  pending-gate --> hw-verification
  steam-input-workshop --> hw-verification
  std-project-split-seams-paths --> std-project-split-seams-kernel
  steam-net-lobbies --> steam-packaging
  steam-input-workshop --> steam-packaging
  packaging-release --> steam-packaging
  std-project-split-seams-kernel --> std-project-split-seams-docs-world
  steam-packaging --> platform-closeout
  packaging-release --> platform-closeout
  std-project-split-seams-docs-world --> std-project-split-seams-docs-ui
  std-project-split-seams-docs-ui --> std-project-split-core
  std-project-split-core --> std-project-split-core-size-1
  std-project-split-core --> std-project-split-ui
  std-project-split-core-size-1 --> std-project-split-core-size-2
  std-project-split-ui --> std-project-split-net
  std-project-split-ui --> std-project-split-ui-size-1
  std-project-split-ui --> std-project-split-ui-size-3
  std-project-split-ui --> std-project-split-ui-size-4
  std-project-split-ui --> std-project-split-ui-size-5
  std-project-split-ui --> std-project-split-ui-size-6
  std-project-split-ui --> std-project-split-ui-size-7
  std-project-split-core-size-2 --> std-project-split-core-lints-a
  std-project-split-net --> std-project-split-net-size
  std-project-split-net --> std-project-split-sim
  std-project-split-ui-size-1 --> std-project-split-ui-size-2
  std-project-split-core-lints-a --> std-project-split-core-lints-b
  std-project-split-net-size --> std-project-split-net-std
  std-project-split-sim --> std-project-split-sim-size-1
  std-project-split-sim --> std-project-split-sim-size-2
  std-project-split-sim --> std-project-split-sim-size-3
  std-project-split-sim --> std-project-split-sim-size-4
  std-project-split-sim --> std-project-split-world
  std-project-split-ui-size-2 --> std-project-split-ui-lints
  std-project-split-ui-size-3 --> std-project-split-ui-lints
  std-project-split-ui-size-4 --> std-project-split-ui-lints
  std-project-split-ui-size-5 --> std-project-split-ui-lints
  std-project-split-ui-size-6 --> std-project-split-ui-lints
  std-project-split-ui-size-7 --> std-project-split-ui-lints
  std-project-split-sim-size-1 --> std-project-split-sim-lints
  std-project-split-sim-size-2 --> std-project-split-sim-lints
  std-project-split-sim-size-3 --> std-project-split-sim-lints
  std-project-split-sim-size-4 --> std-project-split-sim-lints
  std-project-split-world --> std-project-split-logic
  std-project-split-world --> std-project-split-world-size-1
  std-project-split-world --> std-project-split-world-size-2
  std-project-split-world --> std-project-split-world-size-3
  std-project-split-logic --> std-project-split-logic-size-1
  std-project-split-logic --> std-project-split-logic-size-2
  std-project-split-logic --> std-project-split-project-size
  std-project-split-world-size-1 --> std-project-split-world-lints
  std-project-split-world-size-2 --> std-project-split-world-lints
  std-project-split-world-size-3 --> std-project-split-world-lints
  std-project-split-logic-size-1 --> std-project-split-logic-lints
  std-project-split-logic-size-2 --> std-project-split-logic-lints
  std-project-split-project-size --> std-project-split-project-lints
  std-project-split-core-lints-b --> std-project-split-project-lints
  std-project-split-ui-lints --> std-project-split-project-lints
  std-project-split-net-std --> std-project-split-project-lints
  std-project-split-sim-lints --> std-project-split-project-lints
  std-project-split-world-lints --> std-project-split-project-lints
  std-project-split-logic-lints --> std-project-split-project-lints
  std-foundations-core --> std-desktop-errors
  std-project-split-project-lints --> std-desktop-errors
  thread-affinity --> std-desktop-errors
  simd-baseline --> std-desktop-errors
  std-foundations-leaves --> std-mcp-split
  std-foundations-core --> std-mcp-split
  std-foundations-graph --> std-mcp-split
  std-project-split-project-lints --> std-mcp-split
  acoustics-cathedral --> std-mcp-split
  std-perf-render --> std-perf-extraction-profile
  std-project-split-project-lints --> std-perf-extraction-profile
  platform-services --> video-sprite-streams
  std-project-split-project-lints --> video-sprite-streams
  std-render-pipeline-lints --> video-sprite-streams
  std-audio-voice-video --> video-sprite-streams
  std-desktop-errors --> std-desktop-renderer-split
  std-desktop-errors --> std-desktop-rt-runner-split
  std-desktop-errors --> std-desktop-runner-split
  std-desktop-errors --> std-editor
  std-project-split-project-lints --> std-editor
  std-foundations-leaves --> std-editor
  std-foundations-graph --> std-editor
  std-mcp-split --> std-mcp-lints
  std-desktop-renderer-split --> std-desktop-renderer-split-moves
  std-desktop-errors --> std-tooling
  std-editor --> std-tooling
  std-project-split-project-lints --> std-tooling
  thread-affinity --> std-tooling
  simd-baseline --> std-tooling
  std-foundations-leaves --> std-tooling
  std-desktop-renderer-split-moves --> std-desktop-lints
  std-desktop-rt-runner-split --> std-desktop-lints
  std-desktop-runner-split --> std-desktop-lints
  std-editor --> editor-open-project
  std-tooling --> editor-open-project
  std-project-split-core-lints-b --> editor-open-project
  platform-closeout --> macos-signing
  simd-baseline --> macos-signing
  std-tooling --> macos-signing
  std-desktop-lints --> render-pipelining-baseline
  render-pipelining-baseline --> render-pipelining-thread
  render-pipelining-core-split --> render-pipelining-thread
  std-render-pipeline-lints --> render-pipelining-thread
  std-project-split-project-lints --> render-pipelining-thread
  thread-affinity --> render-pipelining-thread
  render-pipelining-thread --> dlss-fg-presentation
  std-dlss --> dlss-fg-presentation
  render-round2 --> dlss-fg-presentation
  render-pipelining-thread --> fx-atmosphere-luts
  std-render-pipeline-lints --> fx-atmosphere-luts
  std-render-shaders --> fx-atmosphere-luts
  std-project-split-project-lints --> fx-atmosphere-luts
  render-round2 --> fx-atmosphere-luts
  render-pipelining-thread --> fx-fog-froxel
  std-render-pipeline-lints --> fx-fog-froxel
  std-render-shaders --> fx-fog-froxel
  std-project-split-project-lints --> fx-fog-froxel
  render-round2 --> fx-fog-froxel
  render-pipelining-thread --> fx-particles-gpu-pools
  std-render-pipeline-lints --> fx-particles-gpu-pools
  std-render-shaders --> fx-particles-gpu-pools
  std-project-split-project-lints --> fx-particles-gpu-pools
  render-round2 --> fx-particles-gpu-pools
  platform-closeout --> std-errors-contract
  simd-baseline --> std-errors-contract
  render-pipelining-thread --> std-errors-contract
  std-foundations-leaves --> std-errors-contract
  std-foundations-graph --> std-errors-contract
  std-foundations-core --> std-errors-contract
  std-project-split-project-lints --> std-errors-contract
  std-render-pipeline-lints --> std-errors-contract
  std-render-shaders --> std-errors-contract
  std-render-base --> std-errors-contract
  std-render-rt --> std-errors-contract
  std-render-post-hiz --> std-errors-contract
  std-render-world --> std-errors-contract
  std-render-ui-physics --> std-errors-contract
  std-desktop-lints --> std-errors-contract
  std-editor --> std-errors-contract
  std-tooling --> std-errors-contract
  std-mcp-lints --> std-errors-contract
  std-sim-physics --> std-errors-contract
  std-sim-fluids-destruction --> std-errors-contract
  std-sim-navigation --> std-errors-contract
  std-sim-ai --> std-errors-contract
  std-sim-gameplay --> std-errors-contract
  std-sim-animation-sequencer --> std-errors-contract
  std-sim-script --> std-errors-contract
  std-sim-terrain --> std-errors-contract
  std-sim-procedural --> std-errors-contract
  std-sim-lod-ml --> std-errors-contract
  std-audio-core --> std-errors-contract
  std-audio-acoustics --> std-errors-contract
  std-audio-acoustics-gpu --> std-errors-contract
  std-audio-voice-video --> std-errors-contract
  std-net-core --> std-errors-contract
  std-net-nat-voice --> std-errors-contract
  std-net-replication --> std-errors-contract
  std-online --> std-errors-contract
  std-steam --> std-errors-contract
  std-locale-text --> std-errors-contract
  std-assets-streaming --> std-errors-contract
  std-xr --> std-errors-contract
  std-dlss --> std-errors-contract
  dlss-fg-presentation --> dlss-fg-context-params
  fx-atmosphere-luts --> fx-atmosphere-integration
  fx-particles-gpu-pools --> fx-particles-shading
  dlss-fg-context-params --> dlss-linux-iq-validation
  std-tooling --> dlss-linux-iq-validation
  fx-atmosphere-luts --> fx-clouds-lighting
  fx-atmosphere-integration --> fx-clouds-lighting
  fx-fog-froxel --> fx-fog-volumes-transparency
  fx-atmosphere-integration --> fx-fog-volumes-transparency
  std-render-world --> fx-fog-volumes-transparency
  dlss-linux-iq-validation --> dlss5-neural
  fx-clouds-lighting --> fx-clouds-temporal-weather
  render-pipelining-thread --> fx-decals-material-response
  std-render-pipeline-lints --> fx-decals-material-response
  std-render-shaders --> fx-decals-material-response
  std-project-split-project-lints --> fx-decals-material-response
  render-round2 --> fx-decals-material-response
  fx-fog-volumes-transparency --> fx-decals-material-response
  classDef done fill:#d4edda,stroke:#2e7d32
  classDef active fill:#fff3cd,stroke:#b8860b
  classDef review fill:#d1ecf1,stroke:#0c5460
  classDef blocked fill:#f8d7da,stroke:#b71c1c
  classDef deferred fill:#e2e3e5,stroke:#6c757d
  class ci-timing-flakes,deps-rustix-advisory,expansion-baseline,plan-node-per-pr,plan-roadmap-sync-1,standards-batch-0,test-ragdoll-limit-measure,test-replication-queue-flake,test-tooling-etxtbsy,advanced-engine,world-suite,std-errors-core,acoustics-cathedral,parity-wave,std-foundations-core,std-foundations-graph,std-foundations-leaves,acoustics-sweep,ai-gameplay-scripting,audio-anim-editor,render-round2,std-render-pipeline-errors,std-render-post-hiz,std-render-world,std-sim-fluids-destruction,std-sim-lod-ml,std-sim-navigation,std-sim-physics,std-sim-procedural,std-sim-terrain,std-sim-ai-size,std-sim-animation-sequencer,std-sim-gameplay-size,std-sim-script-size,render-pipelining-core-split,platform-services,std-render-pipeline-frame,std-render-pipeline-passes,std-render-pipeline-passes-lighting,pending-gate,engine-facade,runtime-perf,thread-affinity,ci-all-platforms,steam-core,std-project-split-decision,platform-runtime,steam-input-workshop,steam-net-lobbies,std-project-split-seams-paths,packaging-release,steam-packaging,platform-closeout done
  class plan-roadmap-sync-2 active
  class ci-release-train,simd-baseline review
  class dlss5-neural blocked
  class hw-verification,macos-signing deferred
```

Snapshot (non-authoritative, computed from the table on 2026-12-21 by
`docs/plans/check_roadmap.py`; recompute at pickup):

- Ready (pending, all dependencies done), 22: `sim-ragdoll-joint-limits` (new, depends
  on `std-sim-physics`), `std-render-base`, `std-render-rt`, `std-render-ui-physics`,
  `std-render-pipeline-frame-moves`, `std-render-shaders`, `std-sim-ai`,
  `std-sim-gameplay`, `std-sim-script`, `std-audio-acoustics`, `std-net-core`,
  `std-net-nat-voice`, `std-net-replication`, `std-online-size-lobby`,
  `std-online-size-token`, `std-audio-voice-video`, `std-assets-streaming`,
  `std-locale-text`, `std-xr` and `std-dlss`. Paused by the owner (no PR, not scheduled until the weekly reset):
  `std-audio-core` and `std-project-split-seams-kernel`, which are ready but stay
  pending.
- In progress: `plan-roadmap-sync-2` (this sync, draft PR to open). In review:
  `simd-baseline` (PR #31, waits for the `train/v0.2.0` release train) and
  `ci-release-train` (PR #52).
- Blocked: `dlss5-neural` (no SDK).
- Owner-deferred (2026-12-20; no dependents, not required for roadmap completion):
  `hw-verification`, `macos-signing`.
- Critical path (longest chain of open nodes, 22): the 12 `std-project-split` nodes
  seams-kernel -> seams-docs-world -> seams-docs-ui -> core -> ui -> net -> sim -> world
  -> logic -> logic-size-2 -> logic-lints -> project-lints, then `std-desktop-errors` ->
  `std-desktop-renderer-split` -> `std-desktop-renderer-split-moves` ->
  `std-desktop-lints` -> `render-pipelining-baseline` -> `render-pipelining-thread` ->
  `fx-atmosphere-luts` -> `fx-atmosphere-integration` -> `fx-fog-volumes-transparency`
  -> `fx-decals-material-response`. `std-project-split-seams-paths` (done) is no longer
  the head. If the phase-2 gate in `std-project-split-net` stops the extraction, root
  re-plans `sim`, `world` and `logic` and the path shortens.

## Open node bodies

One body per node, in table order. Bodies do not repeat status, edges or PR (the table owns them).

## Node std-project-split-seams-paths: public-path compile test

- Objective: phase 1 (seams, inside `engine-project`) of the [project split
  decision](../decisions/engine-project-split.md): public-path compile test. Estimated
  about 650 counted lines (decision appendix).
- Checklist:
  - [ ] `crates/engine-project/tests/public_paths.rs`: one `use` line per downstream item
    path (about 600, from a brace-expanding rerun of the decision's import scan), plus the
    `Runtime` functions, the `scheduled_events::EventTrace` path and the `from_runtime`
    and `capture` calls;
- Aliases: `std-project-split`
- Edge notes: the placeholder's edges: `std-project-split-decision` supplies the layout;
  `std-foundations-core` the procedure; `std-foundations-graph` the migrated
  `engine-graph` and `engine-material-graph` APIs; `acoustics-cathedral` and
  `thread-affinity` wrote `crates/engine-project/` first. From this node on, `cargo test`
  includes `public_paths.rs`, which later nodes extend but never shrink.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs` (new in this node); PR CI green.
- Outcome: merged as `538ef60` (PR #36): the compile-only `tests/public_paths.rs` guard
  covers every downstream item path before any split node moves code.
- Handoff notes: none.

## Node std-project-split-seams-kernel: runtime kernel, RuntimeHost and layer script

- Objective: phase 1 (seams, inside `engine-project`) of the [project split
  decision](../decisions/engine-project-split.md): runtime kernel, RuntimeHost and layer
  script. Estimated about 1,000 counted lines (decision appendix).
- Checklist:
  - [ ] kernel-only files: `spawn`, `apply_components` and `collision_from_scene` out of
    `runtime/scene.rs` into `runtime/spawn.rs`; the frame types out of `runtime/render.rs`
    into `runtime/frame.rs`; `NativeScript`, `ScriptFactory`, `ScriptRegistry`,
    `register_script` and `spawn_owned` out of `runtime/scripts.rs` into
    `runtime/script_registry.rs` (`scripts.rs` keeps `ActiveScript`, `invoke_owned`,
    `despawn_owned`, `destroy_script` and `impl Runtime`); `runtime/mod.rs` re-exports
    them at the same paths; the kernel files do not glob-import their parent;
  - [ ] `runtime/scheduled.rs`: the two `impl Runtime` blocks out of
    `scheduled_events.rs`, which keeps `EventTrace` with `capture` retyped to `&impl
    RuntimeHost`;
  - [ ] `WorldOrigin` moved to the kernel and re-exported from `world/coordinates/mod.rs`;
    `simulation/navigation.rs` import;
  - [ ] the network-attached check moved from `services.rs` to
    `Runtime::prepare_transition`;
  - [ ] `RuntimeHost` trait in `runtime/resources.rs` and `impl RuntimeHost for Runtime`
    in `runtime/host.rs`; the `attach_*` functions, their helpers and `from_runtime` in
    `networking/mod.rs` and `networking/settings.rs` retyped to `RuntimeHost`;
  - [ ] `scripts/ci/check-project-layers.sh` (layer module lists, `use` join and allowlist
    loop, the `Runtime` match, the glob ban, about 45 known-violation entries) and its
    step in `.github/workflows/ci.yml`;
- Aliases: `std-project-split`
- Edge notes: `std-project-split-seams-paths` supplies the path guard. Seams-paths and
  seams-kernel are two nodes because together they come to about 1,650 counted lines, over
  the 1,500 cap; seams-kernel has about 500 lines of headroom if the known-violation list
  is much longer than 45 entries.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: Paused by the owner until the weekly reset; no PR is open or planned
  until it lifts.

## Node std-project-split-seams-docs-world: world, simulation and networking document halves

- Objective: phase 1 (seams, inside `engine-project`) of the [project split
  decision](../decisions/engine-project-split.md): world, simulation and networking
  document halves. Estimated about 1,400 counted lines (decision appendix).
- Checklist:
  - [ ] make the document halves of `world`, `simulation`, `networking` and `acoustics`
    import only core-layer modules; update their callers; delete the matching layer-script
    known violations;
- Aliases: `std-project-split`
- Edge notes: serial with the other seams nodes (each edits the layer script and shared
  callers such as `document.rs` and `schema/`).
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: none.

## Node std-project-split-seams-docs-ui: UI, logic and media document halves

- Objective: phase 1 (seams, inside `engine-project`) of the [project split
  decision](../decisions/engine-project-split.md): UI, logic and media document halves.
  Estimated about 1,400 counted lines (decision appendix).
- Checklist:
  - [ ] make the document halves of the UI, logic and media modules import only core-layer
    modules; move `prefab_entities` and `simulation::remap_animation_bindings` into the
    core layer; delete the matching layer-script known violations;
- Aliases: `std-project-split`
- Edge notes: serial with the other seams nodes (each edits the layer script and shared
  callers such as `document.rs` and `schema/`).
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: none.

## Node std-project-split-core: extract engine-project-core

- Objective: phase 2 (extraction by `git mv` of whole files) of the [project split
  decision](../decisions/engine-project-split.md): create `engine-project-core`;
  `engine-project` re-exports every moved module at its old path. Estimated about 1,300
  counted lines (decision appendix).
- Checklist:
  - [ ] `git mv` the layer's whole files into `crates/engine-project-core/`;
    `engine-project` re-exports each moved module by name at its old path (no glob
    re-export);
  - [ ] extend `public_paths.rs` only by adding paths;
- Aliases: `std-project-split`
- Edge notes: the extraction chain is serial: all six extraction nodes write
  `crates/engine-project/src/lib.rs`, `crates/engine-project/Cargo.toml` and `[workspace]
  members`, and each keeps the layer order of the crate chain, so no area imports one
  extracted after it. After this extraction the crate's size nodes run in parallel with
  the rest of the chain.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; phase-2 re-export rule: every module split
  between the core and this crate re-exports the core half by name at the old path, and
  the layer script's glob ban passes; PR CI green.
- Outcome: pending.
- Handoff notes: none.

## Node std-project-split-ui: extract engine-project-ui

- Objective: phase 2 (extraction by `git mv` of whole files) of the [project split
  decision](../decisions/engine-project-split.md): create `engine-project-ui`;
  `engine-project` re-exports every moved module at its old path. Estimated about 500
  counted lines (decision appendix).
- Checklist:
  - [ ] `git mv` the layer's whole files into `crates/engine-project-ui/`;
    `engine-project` re-exports each moved module by name at its old path (no glob
    re-export);
- Aliases: `std-project-split`
- Edge notes: the extraction chain is serial: all six extraction nodes write
  `crates/engine-project/src/lib.rs`, `crates/engine-project/Cargo.toml` and `[workspace]
  members`, and each keeps the layer order of the crate chain, so no area imports one
  extracted after it. After this extraction the crate's size nodes run in parallel with
  the rest of the chain.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; phase-2 re-export rule: every module split
  between the core and this crate re-exports the core half by name at the old path, and
  the layer script's glob ban passes; PR CI green.
- Outcome: pending.
- Handoff notes: none.

## Node std-project-split-net: extract engine-project-net and run the phase-2 gate

- Objective: phase 2 (extraction by `git mv` of whole files) of the [project split
  decision](../decisions/engine-project-split.md): create `engine-project-net`;
  `engine-project` re-exports every moved module at its old path. Estimated about 400
  counted lines (decision appendix).
- Checklist:
  - [ ] `git mv` the layer's whole files into `crates/engine-project-net/`;
    `engine-project` re-exports each moved module by name at its old path (no glob
    re-export);
  - [ ] run the phase-2 gate: two cold `cargo build -j 8 -p engine-project --timings` runs
    of this head and two of a fresh baseline (the commit before `std-project-split-core`),
    interleaved, same machine and `-j`; record the timings in
    `docs/decisions/engine-project-split.md`;
- Aliases: `std-project-split`
- Edge notes: the extraction chain is serial: all six extraction nodes write
  `crates/engine-project/src/lib.rs`, `crates/engine-project/Cargo.toml` and `[workspace]
  members`, and each keeps the layer order of the crate chain, so no area imports one
  extracted after it. After this extraction the crate's size nodes run in parallel with
  the rest of the chain. Root stops the chain here if the phase-2 gate fails (split span
  less than 15% shorter than the fresh baseline unit): `sim`, `world` and `logic` then
  stay modules of the top crate with their seams work kept, and their nodes are
  re-planned.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; phase-2 re-export rule: every module split
  between the core and this crate re-exports the core half by name at the old path, and
  the layer script's glob ban passes; the phase-2 gate timings and verdict are recorded in
  the decision record; PR CI green.
- Outcome: pending.
- Handoff notes: a gate result far from the model's prediction (about 30 s on the 44 s
  baseline) is recorded with its likely cause either way.

## Node std-project-split-sim: extract engine-project-sim

- Objective: phase 2 (extraction by `git mv` of whole files) of the [project split
  decision](../decisions/engine-project-split.md): create `engine-project-sim`;
  `engine-project` re-exports every moved module at its old path. Estimated about 850
  counted lines (decision appendix).
- Checklist:
  - [ ] `git mv` the layer's whole files into `crates/engine-project-sim/`;
    `engine-project` re-exports each moved module by name at its old path (no glob
    re-export);
  - [ ] move `query_scene`, `debug_scene` and `simulate` to the top crate's
    `simulation/physics.rs`, leaving `run_query` and `summarize` in the area crate; delete
    the layer-script entry;
- Aliases: `std-project-split`
- Edge notes: the extraction chain is serial: all six extraction nodes write
  `crates/engine-project/src/lib.rs`, `crates/engine-project/Cargo.toml` and `[workspace]
  members`, and each keeps the layer order of the crate chain, so no area imports one
  extracted after it. After this extraction the crate's size nodes run in parallel with
  the rest of the chain.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; phase-2 re-export rule: every module split
  between the core and this crate re-exports the core half by name at the old path, and
  the layer script's glob ban passes; PR CI green.
- Outcome: pending.
- Handoff notes: none.

## Node std-project-split-world: extract engine-project-world

- Objective: phase 2 (extraction by `git mv` of whole files) of the [project split
  decision](../decisions/engine-project-split.md): create `engine-project-world`;
  `engine-project` re-exports every moved module at its old path. Estimated about 700
  counted lines (decision appendix).
- Checklist:
  - [ ] `git mv` the layer's whole files into `crates/engine-project-world/`;
    `engine-project` re-exports each moved module by name at its old path (no glob
    re-export);
  - [ ] split `sample_scene` into a `World`-only `sample_world` in the area crate and the
    `Runtime` run in the top crate's `world/water.rs`; delete the layer-script entry;
- Aliases: `std-project-split`
- Edge notes: the extraction chain is serial: all six extraction nodes write
  `crates/engine-project/src/lib.rs`, `crates/engine-project/Cargo.toml` and `[workspace]
  members`, and each keeps the layer order of the crate chain, so no area imports one
  extracted after it. After this extraction the crate's size nodes run in parallel with
  the rest of the chain.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; phase-2 re-export rule: every module split
  between the core and this crate re-exports the core half by name at the old path, and
  the layer script's glob ban passes; PR CI green.
- Outcome: pending.
- Handoff notes: none.

## Node std-project-split-logic: extract engine-project-logic

- Objective: phase 2 (extraction by `git mv` of whole files) of the [project split
  decision](../decisions/engine-project-split.md): create `engine-project-logic`;
  `engine-project` re-exports every moved module at its old path. Estimated about 500
  counted lines (decision appendix).
- Checklist:
  - [ ] `git mv` the layer's whole files into `crates/engine-project-logic/`;
    `engine-project` re-exports each moved module by name at its old path (no glob
    re-export);
- Aliases: `std-project-split`
- Edge notes: the extraction chain is serial: all six extraction nodes write
  `crates/engine-project/src/lib.rs`, `crates/engine-project/Cargo.toml` and `[workspace]
  members`, and each keeps the layer order of the crate chain, so no area imports one
  extracted after it. After this extraction the crate's size nodes run in parallel with
  the rest of the chain.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; phase-2 re-export rule: every module split
  between the core and this crate re-exports the core half by name at the old path, and
  the layer script's glob ban passes; PR CI green.
- Outcome: pending.
- Handoff notes: none.

## Node std-project-split-core-size-1: engine-project-core rendering3d split (first half)

- Objective: phase 3, procedure step 5 for `engine-project-core`: engine-project-core
  rendering3d split (first half); module paths are kept (the parent re-exports the new
  submodules). Estimated about 1,450 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-core`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-core-size-2: engine-project-core rendering3d split (rest) and post

- Objective: phase 3, procedure step 5 for `engine-project-core`: engine-project-core
  rendering3d split (rest) and post; module paths are kept (the parent re-exports the new
  submodules). Estimated about 1,000 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-core`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-core-lints-a: engine-project-core docs and panics (data modules)

- Objective: phase 3, procedure steps 2-4 and 6 for `engine-project-core` (docs, panics,
  types, lints): engine-project-core docs and panics (data modules). Estimated about 1,300
  counted lines (decision appendix).
- Checklist:
  - [ ] docs, `# Errors`/`# Panics`, panics and types (procedure steps 2-4) for the owned
    files;
- Aliases: `std-project-split`
- Edge notes: comes after the crate's size nodes because it adds the step-6 marker.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; procedure steps for `engine-project-core`
  pass for the owned files; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-core-lints-b: engine-project-core docs, panics and marker (render data, documents, kernel)

- Objective: phase 3, procedure steps 2-4 and 6 for `engine-project-core` (docs, panics,
  types, lints): engine-project-core docs, panics and marker (render data, documents,
  kernel). Estimated about 1,200 counted lines (decision appendix).
- Checklist:
  - [ ] docs, `# Errors`/`# Panics`, panics and types (procedure steps 2-4) for the owned
    files;
  - [ ] step-6 crate-root deny marker in `crates/engine-project-core/src/lib.rs`;
- Aliases: `std-project-split`
- Edge notes: comes after the crate's size nodes because it adds the step-6 marker. Owns
  `particles.rs` and `persistence`: `editor-open-project` (user-data accessor) depends on
  this node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; procedure steps for `engine-project-core`
  pass for the owned files; the crate root carries the step-6 deny marker; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-ui-size-1: engine-project-ui interaction split (first part)

- Objective: phase 3, procedure step 5 for `engine-project-ui`: engine-project-ui
  interaction split (first part); module paths are kept (the parent re-exports the new
  submodules). Estimated about 1,400 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-ui`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-ui-size-2: engine-project-ui interaction split (rest) and localization

- Objective: phase 3, procedure step 5 for `engine-project-ui`: engine-project-ui
  interaction split (rest) and localization; module paths are kept (the parent re-exports
  the new submodules). Estimated about 1,300 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-ui`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-ui-size-3: engine-project-ui document split

- Objective: phase 3, procedure step 5 for `engine-project-ui`: engine-project-ui document
  split; module paths are kept (the parent re-exports the new submodules). Estimated about
  1,450 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-ui`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-ui-size-4: engine-project-ui binding split

- Objective: phase 3, procedure step 5 for `engine-project-ui`: engine-project-ui binding
  split; module paths are kept (the parent re-exports the new submodules). Estimated about
  1,400 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-ui`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-ui-size-5: engine-project-ui accessibility split

- Objective: phase 3, procedure step 5 for `engine-project-ui`: engine-project-ui
  accessibility split; module paths are kept (the parent re-exports the new submodules).
  Estimated about 1,100 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-ui`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-ui-size-6: engine-project-ui shaped text and render split

- Objective: phase 3, procedure step 5 for `engine-project-ui`: engine-project-ui shaped
  text and render split; module paths are kept (the parent re-exports the new submodules).
  Estimated about 1,300 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-ui`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-ui-size-7: engine-project-ui layout split

- Objective: phase 3, procedure step 5 for `engine-project-ui`: engine-project-ui layout
  split; module paths are kept (the parent re-exports the new submodules). Estimated about
  550 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-ui`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-ui-lints: engine-project-ui docs, panics and marker

- Objective: phase 3, procedure steps 2-4 and 6 for `engine-project-ui` (docs, panics,
  types, lints): engine-project-ui docs, panics and marker. Estimated about 1,400 counted
  lines (decision appendix).
- Checklist:
  - [ ] docs, `# Errors`/`# Panics`, panics and types (procedure steps 2-4) for the owned
    files;
  - [ ] step-6 crate-root deny marker in `crates/engine-project-ui/src/lib.rs`;
- Aliases: `std-project-split`
- Edge notes: comes after the crate's size nodes because it adds the step-6 marker.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; procedure steps for `engine-project-ui` pass
  for the owned files; the crate root carries the step-6 deny marker; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-net-size: engine-project-net delta split

- Objective: phase 3, procedure step 5 for `engine-project-net`: engine-project-net delta
  split; module paths are kept (the parent re-exports the new submodules). Estimated about
  1,450 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-net`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-net-std: engine-project-net module split, docs and marker

- Objective: phase 3, procedure steps 2-4 and 6 for `engine-project-net` (docs, panics,
  types, lints): engine-project-net module split, docs and marker. Estimated about 1,200
  counted lines (decision appendix).
- Checklist:
  - [ ] docs, `# Errors`/`# Panics`, panics and types (procedure steps 2-4) for the owned
    files;
  - [ ] step-6 crate-root deny marker in `crates/engine-project-net/src/lib.rs`;
- Aliases: `std-project-split`
- Edge notes: comes after the crate's size nodes because it adds the step-6 marker.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; procedure steps for `engine-project-net`
  pass for the owned files; the crate root carries the step-6 deny marker; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-sim-size-1: engine-project-sim joints split

- Objective: phase 3, procedure step 5 for `engine-project-sim`: engine-project-sim joints
  split; module paths are kept (the parent re-exports the new submodules). Estimated about
  1,400 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-sim`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-sim-size-2: engine-project-sim destruction split

- Objective: phase 3, procedure step 5 for `engine-project-sim`: engine-project-sim
  destruction split; module paths are kept (the parent re-exports the new submodules).
  Estimated about 1,200 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-sim`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-sim-size-3: engine-project-sim ragdoll split

- Objective: phase 3, procedure step 5 for `engine-project-sim`: engine-project-sim
  ragdoll split; module paths are kept (the parent re-exports the new submodules).
  Estimated about 1,050 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-sim`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-sim-size-4: engine-project-sim vehicles split

- Objective: phase 3, procedure step 5 for `engine-project-sim`: engine-project-sim
  vehicles split; module paths are kept (the parent re-exports the new submodules).
  Estimated about 800 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-sim`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-sim-lints: engine-project-sim docs, panics and marker

- Objective: phase 3, procedure steps 2-4 and 6 for `engine-project-sim` (docs, panics,
  types, lints): engine-project-sim docs, panics and marker. Estimated about 1,400 counted
  lines (decision appendix).
- Checklist:
  - [ ] docs, `# Errors`/`# Panics`, panics and types (procedure steps 2-4) for the owned
    files;
  - [ ] step-6 crate-root deny marker in `crates/engine-project-sim/src/lib.rs`;
  - [ ] fix the comment in `crates/engine-project/tests/physics_destruction.rs` to match
    its 550-tick run (carried from the placeholder; moved from the platform plan's P3
    follow-up);
- Aliases: `std-project-split`
- Edge notes: comes after the crate's size nodes because it adds the step-6 marker.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; procedure steps for `engine-project-sim`
  pass for the owned files; the crate root carries the step-6 deny marker; the
  `physics_destruction.rs` comment matches its 550-tick run; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-world-size-1: engine-project-world terrain and foliage service split

- Objective: phase 3, procedure step 5 for `engine-project-world`: engine-project-world
  terrain and foliage service split; module paths are kept (the parent re-exports the new
  submodules). Estimated about 1,300 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-world`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-world-size-2: engine-project-world water service split

- Objective: phase 3, procedure step 5 for `engine-project-world`: engine-project-world
  water service split; module paths are kept (the parent re-exports the new submodules).
  Estimated about 850 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-world`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-world-size-3: engine-project-world streaming partition split

- Objective: phase 3, procedure step 5 for `engine-project-world`: engine-project-world
  streaming partition split; module paths are kept (the parent re-exports the new
  submodules). Estimated about 800 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-world`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-world-lints: engine-project-world docs, panics and marker

- Objective: phase 3, procedure steps 2-4 and 6 for `engine-project-world` (docs, panics,
  types, lints): engine-project-world docs, panics and marker. Estimated about 700 counted
  lines (decision appendix).
- Checklist:
  - [ ] docs, `# Errors`/`# Panics`, panics and types (procedure steps 2-4) for the owned
    files;
  - [ ] step-6 crate-root deny marker in `crates/engine-project-world/src/lib.rs`;
- Aliases: `std-project-split`
- Edge notes: comes after the crate's size nodes because it adds the step-6 marker.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; procedure steps for `engine-project-world`
  pass for the owned files; the crate root carries the step-6 deny marker; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-logic-size-1: engine-project-logic progression split

- Objective: phase 3, procedure step 5 for `engine-project-logic`: engine-project-logic
  progression split; module paths are kept (the parent re-exports the new submodules).
  Estimated about 1,500 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-logic`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-logic-size-2: engine-project-logic gameplay and scripting runtime split

- Objective: phase 3, procedure step 5 for `engine-project-logic`: engine-project-logic
  gameplay and scripting runtime split; module paths are kept (the parent re-exports the
  new submodules). Estimated about 1,000 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project-logic`. Size nodes keep
  module paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-logic-lints: engine-project-logic docs, panics and marker

- Objective: phase 3, procedure steps 2-4 and 6 for `engine-project-logic` (docs, panics,
  types, lints): engine-project-logic docs, panics and marker. Estimated about 650 counted
  lines (decision appendix).
- Checklist:
  - [ ] docs, `# Errors`/`# Panics`, panics and types (procedure steps 2-4) for the owned
    files;
  - [ ] step-6 crate-root deny marker in `crates/engine-project-logic/src/lib.rs`;
- Aliases: `std-project-split`
- Edge notes: comes after the crate's size nodes because it adds the step-6 marker.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; procedure steps for `engine-project-logic`
  pass for the owned files; the crate root carries the step-6 deny marker; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-project-size: engine-project render3d and acoustics collect split

- Objective: phase 3, procedure step 5 for `engine-project`: engine-project render3d and
  acoustics collect split; module paths are kept (the parent re-exports the new
  submodules). Estimated about 1,250 counted lines (decision appendix).
- Checklist:
  - [ ] split the owned files under the size limits; the parent module re-exports the new
    submodules so module paths do not change;
- Aliases: `std-project-split`
- Edge notes: after the extraction that creates `engine-project`. Size nodes keep module
  paths, so they never conflict with a later extraction node.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-project-split-project-lints: engine-project top crate docs, panics, marker and test binaries

- Objective: phase 3, procedure steps 2-4 and 6 for `engine-project` (docs, panics, types,
  lints): engine-project top crate docs, panics, marker and test binaries. Estimated about
  1,300 counted lines (decision appendix).
- Checklist:
  - [ ] docs, `# Errors`/`# Panics`, panics and types (procedure steps 2-4) for the owned
    files;
  - [ ] step-6 crate-root deny marker in `crates/engine-project/src/lib.rs`;
  - [ ] group the top crate's test files into one binary per area
    (`crates/engine-project/tests/<area>/main.rs` with one `mod` per former file, by `git
    mv`); a file-level `#![cfg(..)]` becomes a `#[cfg(..)]` on its `mod` line;
- Aliases: `std-project-split`
- Edge notes: comes after the crate's size nodes because it adds the step-6 marker. Comes
  after the six other lints nodes because they move or edit `crates/engine-project/tests`
  files. Terminal node of the split: it owns `runtime/` (`runtime/retained.rs` for
  `render-pipelining-thread`, `runtime/render3d.rs` for `fx-particles-gpu-pools`) and the
  video adapter (`video-sprite-streams`); nodes that need the whole split
  (`std-desktop-errors`, `std-editor`, `std-tooling`, `std-mcp-split`,
  `std-perf-extraction-profile`, `std-errors-contract`, the `fx-*` chain roots) depend on
  it.
- Acceptance checks: `cargo test --workspace --locked`, `cargo check --workspace`, `bash
  scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh` pass; no
  public `engine_project::` path changes; `cargo test` includes
  `crates/engine-project/tests/public_paths.rs`, extended but never shrunk; `bash
  scripts/ci/check-project-layers.sh` passes; procedure steps for `engine-project` pass
  for the owned files; the crate root carries the step-6 deny marker; PR CI green.
- Outcome: pending.
- Handoff notes: functions over 100 lines (`clippy::too_many_lines`) are not counted in
  the size estimate and may add a node per crate.

## Node std-render-pipeline-frame: frame path split

- Objective: first of two frame-path size PRs: `render_view_with_visibility` (526 lines
  in `src/pipeline.rs`, 2,335 lines) becomes stage functions under 100 lines in new
  `src/pipeline/view*.rs` submodules, and the frame path's options structs replace
  functions with more than 6 parameters in `src/pipeline.rs` and `src/feature.rs`.
  Estimate (see [size counting](#assumptions)): about 750 moved lines (1,500 counted)
  plus about 300 rewritten, about 1,800 counted.
- Checklist:
  - [ ] split `render_view_with_visibility` into stage functions under 100 lines;
  - [ ] move the view path into `src/pipeline/view*.rs`;
  - [ ] options structs instead of more than 6 parameters.
- Aliases: `std-render`
- Edge notes: consumes the error enum from `std-render-pipeline-errors` (same files).
  Different files from `std-render-pipeline-passes` and
  `std-render-pipeline-passes-lighting`, so those run in parallel.
- Acceptance checks: `rg -n "allow\(clippy::too_many_arguments\)"
  crates/engine-render-pipeline/src/pipeline.rs crates/engine-render-pipeline/src/feature.rs
  crates/engine-render-pipeline/src/pipeline` prints nothing; the new `view*.rs` files
  are under 800 lines and no function in them is over 100 (step 5 checks);
  `cargo test -p engine-render-pipeline --locked`; GPU suite on the RTX 5080 recorded.
- Outcome: merged as `c373302` (PR #32): `render_view_with_visibility` is split into
  stage functions under 100 lines each in view submodules, behaviour-neutral.
- Handoff notes: `std-perf-render` later removes the per-frame view clone and `String`
  feature keys in `render_view_with_visibility`; keep the split behaviour-neutral.
  `std-render-pipeline-frame-moves` brings the rest of both files under 800 lines.

## Node std-render-pipeline-frame-moves: frame path file splits

- Objective: second frame-path size PR: the rest of `src/pipeline.rs` and
  `src/feature.rs` (1,013 lines) moved into submodules so every file is under 800 lines
  (procedure step 5). Verbatim moves plus `mod`/`use` lines: about 900 lines of
  `pipeline.rs` and 360 of `feature.rs`, about 2,600 counted (mostly moves).
- Checklist:
  - [ ] split the remaining `pipeline.rs` under 800 lines;
  - [ ] split `feature.rs` under 800 lines.
- Aliases: `std-render`
- Edge notes: `std-render-pipeline-frame` writes the same two files first (hard edge).
- Acceptance checks: `find crates/engine-render-pipeline/src/pipeline*
  crates/engine-render-pipeline/src/feature* -name '*.rs' | xargs wc -l` shows no file
  over 800 lines (step 5);
  `git diff --color-moved=dimmed-zebra` shows only moved blocks and `mod`/`use` lines;
  `cargo test -p engine-render-pipeline --locked`; GPU suite on the RTX 5080 recorded.
- Outcome: pending.
- Handoff notes: behaviour-neutral; no logic changes in this PR.

## Node std-render-pipeline-passes: pass module splits

- Objective: procedure steps 4-5 for the mesh and post passes: `src/builtin/mesh.rs`
  (1,544 lines; `prepare` 528) and `src/post/gpu.rs` (1,026; `encode` 308). Estimate:
  about 1,270 moved lines (2,540 counted) plus about 300 rewritten for the stage
  functions, about 2,850 counted, mostly moves.
- Checklist:
  - [ ] split `prepare` and `encode` into functions under 100 lines;
  - [ ] split both files into submodules under 800 lines;
  - [ ] options structs, no `too_many_arguments` allows.
- Aliases: `std-render`
- Edge notes: consumes the error enum from `std-render-pipeline-errors`. Disjoint files
  from `std-render-pipeline-passes-lighting` and `std-render-pipeline-frame` (parallel).
- Acceptance checks: `rg -n "allow\(clippy::too_many_arguments\)"
  crates/engine-render-pipeline/src/builtin crates/engine-render-pipeline/src/post`
  prints nothing; `find crates/engine-render-pipeline/src/builtin
  crates/engine-render-pipeline/src/post -name '*.rs' | xargs wc -l` shows no file over
  800 lines (step 5); `cargo test -p engine-render-pipeline --locked`; GPU suite on the
  RTX 5080 recorded.
- Outcome: merged as `41a7a66` (PR #39): `builtin/mesh.rs` and `post/gpu.rs` are split
  under the size limits, with options structs replacing the functions over six
  parameters.
- Handoff notes: behaviour-neutral apart from the function splits.

## Node std-render-pipeline-passes-lighting: lighting and particle module splits

- Objective: procedure steps 4-5 for `src/lighting.rs` (1,415 lines) and
  `src/particles/mod.rs` (920). Estimate: about 1,035 moved lines (2,070 counted) plus
  about 150 for options structs, about 2,200 counted, mostly moves.
- Checklist:
  - [ ] split both files into submodules under 800 lines;
  - [ ] options structs, no `too_many_arguments` allows.
- Aliases: `std-render`
- Edge notes: consumes the error enum from `std-render-pipeline-errors`. Disjoint files
  from `std-render-pipeline-passes` (parallel).
- Acceptance checks: `rg -n "allow\(clippy::too_many_arguments\)"
  crates/engine-render-pipeline/src/lighting.rs crates/engine-render-pipeline/src/particles`
  prints nothing; `find crates/engine-render-pipeline/src/particles
  crates/engine-render-pipeline/src/lighting* -name '*.rs' | xargs wc -l` shows no file
  over 800 lines; `cargo test -p engine-render-pipeline --locked`; GPU
  suite on the RTX 5080 recorded.
- Outcome: merged as `6bac950` (PR #38): `lighting.rs` and `particles/mod.rs` are split
  into submodules, so no file exceeds 800 lines and no function 100 lines, as
  behaviour-neutral moves.
- Handoff notes: the inline WGSL `pcg` in `particles/mod.rs` moves to the shared shader
  modules in `std-render-shaders`; leave it in place here.

## Node std-render-shaders: WGSL deduplication (F13)

- Objective: deduplicate `engine_light_contribution`, `engine_direct_lighting`,
  `engine_indirect_lighting`, `engine_world_from_local` and `pcg` through the existing
  `#import` composition. About 600 lines.
- Checklist:
  - [ ] one shared module per function, imported by every user;
  - [ ] remove the copies from `src/wgsl/`, `src/sprite_lighting/` and inline WGSL in
    `src/particles/`;
  - [ ] a naga validation test per composed module.
- Aliases: `std-render`
- Edge notes: `std-render-pipeline-passes-lighting` owns `particles/mod.rs` (inline
  `pcg`) and `lighting.rs`, so this node follows it. `std-render-pipeline-lints` follows this node
  (it lints the whole crate, including `src/shader.rs` and the WGSL this node moves).
- Acceptance checks: naga validation tests pass for each composed shader module;
  `rg -c "fn engine_light_contribution" crates/engine-render-pipeline/src` finds one
  definition; `cargo test -p engine-render-pipeline --locked`; GPU suite on the RTX 5080
  recorded.
- Outcome: pending.
- Handoff notes: none.

## Node std-render-pipeline-lints: render-pipeline docs, panics and marker

- Objective: procedure steps 2, 3 and 6 for `engine-render-pipeline` (docs over 22k
  lines, `unwrap`/`expect`, deny marker) plus step 5 for the remaining oversize files
  (`atmosphere/` and others). Final node of the render-pipeline chain.
- Checklist:
  - [ ] docs with `# Errors`/`# Panics`;
  - [ ] remove or justify `unwrap`/`expect`;
  - [ ] split the remaining oversize files;
  - [ ] crate-root deny marker.
- Aliases: `std-render`
- Edge notes: `clippy::too_many_lines` needs the frame and pass splits merged first
  (`std-render-pipeline-frame-moves`, which follows `std-render-pipeline-frame`,
  `std-render-pipeline-passes` and `std-render-pipeline-passes-lighting`).
  `std-render-shaders` writes `src/shader.rs` and inline WGSL in `src/particles/`, files
  this node owns, so it follows that node too; outside dependents of this node therefore
  also wait for the WGSL deduplication.
- Acceptance checks: procedure steps 1-6 all pass for `engine-render-pipeline`;
  `cargo test --doc -p engine-render-pipeline --locked`;
  `cargo test -p engine-render-pipeline --locked`; `bash scripts/ci/check-typed-result.sh`
  includes the crate; GPU suite with `--include-ignored --test-threads=1` on the RTX 5080
  recorded.
- Outcome: pending.
- Handoff notes: outside dependents that need "the render pipeline refactored" point
  here.

## Node std-render-base: engine-render and engine-render-wgpu standards

- Objective: the full procedure for `engine-render` (3.5k lines) and
  `engine-render-wgpu` (3.4k; 1 oversize file, 7 `anyhow` lines). About 1,100 lines.
- Checklist:
  - [ ] steps 1-6 per crate, one commit each.
- Aliases: `std-render`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p engine-render
  -p engine-render-wgpu --locked`; GPU suites pass with `cargo test -p engine-render -p
  engine-render-wgpu --locked -- --include-ignored --test-threads=1` on the RTX 5080
  (local run, recorded).
- Outcome: pending.
- Handoff notes: none.

## Node std-render-rt: engine-render-rt standards

- Objective: the full procedure for `engine-render-rt` (6.4k lines, 1 oversize file, no
  `anyhow`). About 1,100 lines.
- Checklist:
  - [ ] steps 1-6; split the oversize file.
- Aliases: `std-render`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6; `cargo test -p engine-render-rt --locked`; GPU
  suite `--include-ignored --test-threads=1` on the RTX 5080 recorded.
- Outcome: pending.
- Handoff notes: the unrefined `dlss-ray-reconstruction` will depend on this node.

## Node std-render-post-hiz: post-effects and Hi-Z standards

- Objective: the full procedure for `engine-render-post-effects` (1.5k lines) and
  `engine-render-hiz` (0.7k); 12 `anyhow` lines, 1 oversize file; merged because each
  alone is small. About 900 lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-render`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p
  engine-render-post-effects -p engine-render-hiz --locked`; GPU suites pass with `cargo
  test -p engine-render-post-effects -p engine-render-hiz --locked -- --include-ignored
  --test-threads=1` on the RTX 5080 (local run, recorded).
- Outcome: merged as `cf32348` (PR #37): `engine-render-post-effects` and
  `engine-render-hiz` return typed `thiserror` errors instead of `anyhow`, with the
  review round 2 fixes.
- Handoff notes: none.

## Node std-render-world: engine-world-render standards

- Objective: the full procedure for `engine-world-render` (3.9k lines, 3 oversize files,
  12 `anyhow` lines). About 1,400 lines.
- Checklist:
  - [ ] steps 1-6; split the three oversize files.
- Aliases: `std-render`
- Edge notes: `std-foundations-core` supplies the procedure (`Stage`/`AppState`
  `#[non_exhaustive]` is visible here).
- Acceptance checks: procedure steps 1-6; `cargo test -p engine-world-render --locked`;
  GPU suites pass with `cargo test -p engine-world-render --locked -- --include-ignored
  --test-threads=1` on the RTX 5080 (local run, recorded).
- Outcome: merged as `ff18951` (PR #35): `engine-world-render` gets a `thiserror` error
  type in `src/error.rs` and its public API moves to `engine_core::Result`.
- Handoff notes: none.

## Node std-render-ui-physics: UI and physics render standards

- Objective: the full procedure for `engine-ui-render` (2.3k lines) and
  `engine-physics-render` (2.0k); 12 `anyhow` lines, no oversize files. About 1,000
  lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-render`
- Edge notes: `std-foundations-core` supplies the procedure. `engine-ui-render`
  dev-depends on `engine-desktop`, so its typed check stays `--lib` only (as
  `std-errors-core` specifies); no edge to the desktop nodes.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p
  engine-ui-render -p engine-physics-render --locked`; GPU suites pass with `cargo test
  -p engine-ui-render -p engine-physics-render --locked -- --include-ignored
  --test-threads=1` on the RTX 5080 (local run, recorded).
- Outcome: pending.
- Handoff notes: none.

## Node std-desktop-errors: engine-desktop error enums and boundary conversion

- Objective: procedure step 1 for `engine-desktop`'s library modules (16.9k lines, 49
  `anyhow` lines); the runner keeps `anyhow` and converts engine-core errors at the
  boundary with `.map_err(IntoStdError::into_std)?` (for example `self.tick(..)?` in
  `crates/engine-desktop/src/runner.rs:513`), which type-checks under both aliases and
  so passes both the default build and the scoped `--lib` typed check; never through
  `Error::from_anyhow` or a plain `?`. The contract step deletes `from_anyhow`, the
  `anyhow::Error` impl of the trait and `From<Error> for anyhow::Error` (so a plain `?`
  into `anyhow` stops compiling), and these call sites keep compiling. About 600 lines.
- Checklist:
  - [ ] `thiserror` enums for the library modules;
  - [ ] boundary conversions in `runner.rs`.
- Aliases: `std-desktop-tooling`
- Edge notes: `std-foundations-core` supplies the procedure; `std-project-split-project-lints`
  (last node of the `std-project-split` group) the final project crate layout
  (engine-desktop imports it); `thread-affinity` and
  `simd-baseline` write the desktop runner entry first (recorded user-decision
  exception). `std-editor` and `std-tooling` depend on this node because their typed
  `--lib` checks compile `engine-desktop`.
- Acceptance checks: step 1 for `engine-desktop` library modules;
  `rg -n "from_anyhow" crates/engine-desktop` prints nothing;
  `cargo test -p engine-desktop --locked`; PR CI green.
- Outcome: pending.
- Handoff notes: none.

## Node std-desktop-renderer-split: desktop renderer split (temporal and generation paths)

- Objective: first of two size PRs for `crates/engine-desktop/src/renderer/mod.rs`
  (2,648 lines, of which about 435 are the test module): procedure steps 4-5 for the
  temporal, upscale and super-resolution path (`render_temporal` through `super_resolve`)
  and the frame-generation path (`render_generated` through `capture_generated_frames`),
  moved into new submodules; `super_resolve` (178 lines) and `generate_with_stage` (292)
  split under 100 lines; the `super_resolve` parameters become an options struct.
  Estimate (see [size counting](#assumptions)): about 900 moved lines (1,800 counted)
  plus about 300 rewritten, about 2,100 counted, mostly moves.
- Checklist:
  - [ ] move the temporal/upscale/super-resolution and frame-generation paths into new
    `renderer/` submodules;
  - [ ] split `super_resolve` and `generate_with_stage` under 100 lines;
  - [ ] `super_resolve` options struct.
- Aliases: `std-desktop-tooling`
- Edge notes: consumes the error enums from `std-desktop-errors`; parallel with
  `std-desktop-rt-runner-split` and `std-desktop-runner-split` (disjoint files: this
  node never edits `renderer/rt.rs` or `renderer/sprite.rs`, and their `mod rt;` and
  `mod sprite;` lines in `mod.rs` stay unchanged when those files become directories).
- Acceptance checks: `rg -n "allow\(clippy::too_many_arguments\)"
  crates/engine-desktop/src/renderer/mod.rs` prints nothing (step 4); the new
  submodules are under 800 lines and their functions under 100;
  `cargo test -p engine-desktop --locked`.
- Outcome: pending.
- Handoff notes: `std-desktop-renderer-split-moves` brings `mod.rs` itself under 800
  lines.

## Node std-desktop-renderer-split-moves: desktop renderer split (remaining moves)

- Objective: second size PR for `crates/engine-desktop/src/renderer/mod.rs`: move the
  `DesktopHost` stages and `copy_streams`, the frame, 2D and 3D render path
  (`render` through `render_eyes`), the status helpers (`lighting_status_of` through
  `auto_temporal_framegen_reason`) and the test module into submodules, so `mod.rs` is
  under 800 lines (step 5). About 1,100 moved lines, about 2,200 counted, verbatim moves
  plus `mod`/`use` lines.
- Checklist:
  - [ ] move the listed blocks into new `renderer/` submodules;
  - [ ] move the test module into a test submodule.
- Aliases: `std-desktop-tooling`
- Edge notes: `std-desktop-renderer-split` writes `renderer/mod.rs` first (same file,
  hard edge); disjoint from `renderer/rt.rs` and `renderer/sprite.rs`.
- Acceptance checks: `find crates/engine-desktop/src/renderer -maxdepth 1 -name '*.rs'
  | xargs wc -l` shows `mod.rs` and the new submodules under 800 lines;
  `git diff --color-moved=dimmed-zebra` shows only moved blocks and `mod`/`use` lines;
  `cargo test -p engine-desktop --locked`.
- Outcome: pending.
- Handoff notes: behaviour-neutral; no logic changes in this PR.

## Node std-desktop-rt-runner-split: desktop renderer RT and sprite split

- Objective: procedure step 5 for `crates/engine-desktop/src/renderer/rt.rs` (1,359
  lines) and `crates/engine-desktop/src/renderer/sprite.rs` (1,307): each becomes a
  directory module (`renderer/rt/`, `renderer/sprite/`) with files under 800 lines and
  functions under 100. About 1,370 moved lines, about 2,750 counted, mostly moves.
  The ID keeps "runner" for history; `runner.rs` moved to `std-desktop-runner-split`.
- Checklist:
  - [ ] split `renderer/rt.rs` under 800 lines per file;
  - [ ] split `renderer/sprite.rs` under 800 lines per file;
  - [ ] functions under 100 lines in both.
- Aliases: `std-desktop-tooling`
- Edge notes: consumes the error enums from `std-desktop-errors`. These two files are
  owned by this node alone; `renderer/mod.rs` (the other renderer split nodes) and
  `src/runner.rs` (`std-desktop-runner-split`) are disjoint, so all three run in
  parallel.
- Acceptance checks: `find crates/engine-desktop/src/renderer/rt*
  crates/engine-desktop/src/renderer/sprite* -name '*.rs' | xargs wc -l` shows no file
  over 800 lines; `cargo test -p engine-desktop --locked`.
- Outcome: pending.
- Handoff notes: keep the split behaviour-neutral.

## Node std-desktop-runner-split: desktop runner and accessibility split

- Objective: procedure step 5 for `crates/engine-desktop/src/runner.rs` (953 lines),
  `src/accessibility.rs` (864) and any other file or function over the limits in
  `crates/engine-desktop/src/` outside `renderer/`. About 520 moved lines plus function
  splits, about 1,200 counted.
- Checklist:
  - [ ] split `runner.rs` and `accessibility.rs` under 800 lines;
  - [ ] functions under 100 lines outside `renderer/`.
- Aliases: `std-desktop-tooling`
- Edge notes: consumes the error enums from `std-desktop-errors` (which edits the
  boundary conversions in `runner.rs` first).
- Acceptance checks: `find crates/engine-desktop/src -path '*/renderer' -prune -o
  -name '*.rs' -print | xargs wc -l | awk '$1 > 800 && $2 != "total"'` prints nothing;
  `cargo test -p engine-desktop --locked`.
- Outcome: pending.
- Handoff notes: `render-pipelining-baseline` and `render-pipelining-thread` rewrite
  `runner.rs` afterwards; keep the split behaviour-neutral.

## Node std-desktop-lints: desktop docs, panics and marker

- Objective: procedure steps 2, 3 and 6 for `engine-desktop` after the splits. Final
  desktop node.
- Checklist:
  - [ ] docs, panics, crate-root deny marker.
- Aliases: `std-desktop-tooling`
- Edge notes: `clippy::too_many_lines` needs all four split nodes merged
  (`std-desktop-renderer-split-moves`, which follows `std-desktop-renderer-split`,
  `std-desktop-rt-runner-split` and `std-desktop-runner-split`).
- Acceptance checks: procedure steps 1-6 for `engine-desktop` (step 1 for library
  modules); `cargo test -p engine-desktop --locked`; `bash scripts/ci/check-typed-result.sh`
  with the crate marked; `bash scripts/ci/check-desktop-examples.sh` passes.
- Outcome: pending.
- Handoff notes: `render-pipelining-baseline` and the DLSS chain depend on this node.

## Node std-editor: engine-editor standards

- Objective: the full procedure for `engine-editor` (5.1k lines, 1 oversize file, 26
  re-export uses), including F6 `// SAFETY:` comments in `native/messages.rs`,
  `smoke.rs` and `window.rs`. About 1,200 lines.
- Checklist:
  - [ ] clear the `engine_core::anyhow` re-export users in `src`: `lib.rs`,
    `controller.rs:6-8` and `native/mod.rs:13-15` (both rustfmt-split
    `use engine_core::{..}` groups), `native/win.rs`, `portable/mod.rs`;
  - [ ] and in tests: `crates/engine-editor/tests/controller.rs:8` and
    `crates/engine-editor/tests/controller_behavior.rs:7`;
  - [ ] F6 `// SAFETY:` comments;
  - [ ] steps 2-6.
- Aliases: `std-desktop-tooling`
- Edge notes: `std-desktop-errors` (engine-editor depends on engine-desktop, so its
  typed `--lib` check needs desktop's boundary conversion); `std-project-split-project-lints`
  (project crate layout); `std-foundations-leaves` (`engine-editor-settings`) and
  `std-foundations-graph` (`engine-editor-graph` `FileError`) supply migrated APIs.
- Acceptance checks: procedure steps 1-6 for `engine-editor`
  (`bash scripts/ci/check-anyhow-reexport.sh crates/engine-editor` passes);
  `cargo test -p engine-editor --locked`.
- Outcome: pending.
- Handoff notes: user list found with `rg -U` using the guard script's pattern on
  `e121afe`.

## Node std-tooling: engine-tooling standards

- Objective: the full procedure for `engine-tooling` (10.3k lines, 2 oversize files).
  It keeps its own `anyhow` dependency (step 1 adapted: never the re-export) and
  converts engine-core errors at the boundary with `.map_err(IntoStdError::into_std)?`.
  About 1,300 lines.
- Checklist:
  - [ ] switch re-export users in `src` to tooling's own `anyhow`: `cli/build.rs`,
    `cli/errors.rs`, `cli/run.rs`, `mcp_tools/support.rs`, `play_host.rs:9-11` (a
    rustfmt-split group), `runtime_entry.rs`;
  - [ ] the runtime-compiled game fixture in `tests/runtime_pipeline.rs:88-90`:
    `engine_core::anyhow::anyhow!` becomes `engine_core::Error::msg`;
  - [ ] keep the `configure` fixtures in `tests/mcp_exec.rs:117` and
    `tests/editor_hot_reload.rs:83` returning `engine_core::Result` with `?` only (the
    script cannot see a future `bail!`);
  - [ ] steps 2-6; split the two oversize files.
- Aliases: `std-desktop-tooling`
- Edge notes: `std-desktop-errors` and `std-editor` (its typed `--lib` check compiles
  both); `std-project-split-project-lints` (project layout); `thread-affinity` and `simd-baseline`
  (the latter writes `src/compiler/` first, user-decision exception);
  `std-foundations-leaves` (`engine-log` `InitError`, `engine-platform` enums).
- Acceptance checks: `rg -n "from_anyhow" crates/engine-tooling` prints nothing;
  procedure steps 1-6 for `engine-tooling` (step 1 adapted);
  `bash scripts/ci/check-anyhow-reexport.sh crates/engine-tooling` passes;
  `cargo test -p engine-tooling --locked`; `bash scripts/ci/check-desktop-examples.sh`.
- Outcome: pending.
- Handoff notes: `examples/first-project/src/lib.rs:3` (an `engine::core::{..}` group)
  is cleared by `std-errors-contract` with the other examples, not here.

## Node std-mcp-split: engine-mcp tool registry split

- Objective: procedure steps 4-5 for `engine-mcp` (13.7k lines): 25 oversize `tools()`
  registries (justify as data tables with a documented exception, or split per tool)
  and 3 oversize files. About 1,400 lines.
- Checklist:
  - [ ] decide per registry: data-table exception or per-tool split;
  - [ ] split the 3 oversize files.
- Aliases: `std-desktop-tooling`
- Edge notes: `std-foundations-core` (procedure); `std-foundations-leaves`
  (`engine-mcp` depends on `engine-editor-settings`, migrated there; `std-mcp-lints`
  reaches it through this node); `std-foundations-graph`
  (`tools/graph.rs` builds `engine-graph` types); `std-project-split-project-lints` (engine-mcp
  imports the project crates); `acoustics-cathedral` (done) wrote
  `crates/engine-mcp/tests/acoustics.rs`.
- Acceptance checks: step 4 and step 5 checks for `engine-mcp`;
  `cargo test -p engine-mcp --locked` with tool-count fixtures unchanged unless
  intentionally updated.
- Outcome: pending.
- Handoff notes: none.

## Node std-mcp-lints: engine-mcp errors, docs, panics and marker

- Objective: procedure steps 1, 2, 3 and 6 for `engine-mcp` after the split. About
  1,200 lines.
- Checklist:
  - [ ] error enum, docs, panics, crate-root deny marker.
- Aliases: `std-desktop-tooling`
- Edge notes: follows `std-mcp-split` (same crate).
- Acceptance checks: procedure steps 1-6 for `engine-mcp`; `cargo test -p engine-mcp
  --locked` (tool-count fixtures again).
- Outcome: pending.
- Handoff notes: none.

## Node std-sim-physics: physics and XPBD standards

- Objective: the full procedure for `engine-physics` (6.1k lines) and `engine-xpbd`
  (2.2k), including `step_vehicle` (369 lines) and the string-literal error in
  `engine-physics/src/dim2.rs`. About 1,400 lines.
- Checklist:
  - [ ] split `step_vehicle` under 100 lines;
  - [ ] typed error for `dim2.rs`;
  - [ ] steps 1-6 per crate.
- Aliases: `std-simulation`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p engine-physics
  -p engine-xpbd --locked`; `cargo test --workspace --locked`.
- Outcome: merged as `f679723` (PR #44): `engine-physics` and `engine-xpbd` pass
  procedure steps 1-6, with `step_vehicle` split and a typed error replacing the
  `dim2.rs` string error.
- Handoff notes: Known follow-up (recorded, not scheduled): the `engine-xpbd`
  `ProxyShape` docs diverge from `engine_fluids::ProxyShape`, which is now
  `#[non_exhaustive]`; fix it in the next node that touches `engine-xpbd`.

## Node std-sim-fluids-destruction: fluids and destruction standards

- Objective: the full procedure for `engine-fluids` (2.5k lines) and
  `engine-destruction` (1.9k; 1 oversize file). About 800 lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-simulation`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p engine-fluids
  -p engine-destruction --locked`; `cargo test --workspace --locked`.
- Outcome: merged as `0b2031f` (PR #47): `engine-fluids` and `engine-destruction` pass
  the per-crate procedure, with hand-written typed `Error` enums and behaviour
  unchanged.
- Handoff notes: none.

## Node std-sim-navigation: navigation standards

- Objective: the full procedure for `engine-navigation` (3.0k lines, 16 `anyhow` lines,
  1 oversize file), including the bare unwraps in `src/crowd.rs`. About 900 lines.
- Checklist:
  - [ ] remove or justify the `crowd.rs` unwraps;
  - [ ] steps 1-6.
- Aliases: `std-simulation`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6; `cargo test -p engine-navigation --locked`;
  `cargo test --workspace --locked`.
- Outcome: merged as `c153ec2` (PR #45): `engine-navigation` passes the per-crate
  procedure, including the bare unwraps in `src/crowd.rs`, with behaviour unchanged.
- Handoff notes: none.

## Node std-sim-ai-size: engine-ai file splits

- Objective: procedure step 5 for `engine-ai`: `src/state_tree/exec.rs` (1,094
  lines), `src/state_tree/compile.rs` (1,084) and `src/behavior_tree/exec.rs` (933) split
  under 800 lines per file and 100 per function. Estimate (see
  [size counting](#assumptions)): about 1,160 moved lines, about 2,320 counted, mostly
  moves.
- Checklist:
  - [ ] split the three files and their functions over 100 lines.
- Aliases: `std-simulation`
- Edge notes: `std-foundations-core` (procedure); `std-foundations-graph` changes the
  `engine-graph` API the state and behaviour trees compile against.
- Acceptance checks: `find crates/engine-ai/src -name '*.rs' | xargs wc -l | awk '$1 > 800
  && $2 != "total"'` prints nothing; `cargo test -p engine-ai --locked`.
- Outcome: merged as `14d97b5` (PR #40): oversize `engine-ai` files and functions are
  split by behaviour-neutral moves (`state_tree/exec.rs` becomes `exec/`).
- Handoff notes: behaviour-neutral; `std-sim-ai` follows with the rest of the procedure.

## Node std-sim-ai: engine-ai standards

- Objective: procedure steps 1-4 and 6 for `engine-ai` (7.8k lines, no `anyhow`) after
  its file splits: docs, panics, types and the crate-root deny marker. About 800 lines.
- Checklist:
  - [ ] steps 1-4 and 6 (step 5 done in `std-sim-ai-size`).
- Aliases: `std-simulation`
- Edge notes: `std-sim-ai-size` splits the oversize files first (`clippy::too_many_lines`
  in step 6 needs them merged; hard edge, same crate); `std-foundations-graph` patches
  `crates/engine-ai/src/blackboard.rs` (same path) before it, through that node.
- Acceptance checks: procedure steps 1-6; `cargo test -p engine-ai --locked`;
  `cargo test --workspace --locked`.
- Outcome: pending.
- Handoff notes: none.

## Node std-sim-gameplay-size: engine-gameplay file splits

- Objective: procedure step 5 for `engine-gameplay`: `src/ability/system.rs`
  (1,375 lines), `src/dialogue.rs` (947) and `src/ability/abilities.rs` (848) split under
  800 lines per file and 100 per function. Estimate: about 1,220 moved lines, about
  2,440 counted, mostly moves.
- Checklist:
  - [ ] split the three files and their functions over 100 lines.
- Aliases: `std-simulation`
- Edge notes: `std-foundations-core` (procedure); `std-foundations-graph` (migrated
  `engine-graph` API used by gameplay graph kinds).
- Acceptance checks: `find crates/engine-gameplay/src -name '*.rs' | xargs wc -l | awk '$1 >
  800 && $2 != "total"'` prints nothing; `cargo test -p engine-gameplay --locked`.
- Outcome: merged as `fb476a1` (PR #41): oversize ability and dialogue files in
  `engine-gameplay` are split into size-compliant modules, behaviour-neutral.
- Handoff notes: behaviour-neutral; `std-sim-gameplay` follows with the rest of the procedure.

## Node std-sim-gameplay: engine-gameplay standards

- Objective: procedure steps 1-4 and 6 for `engine-gameplay` (5.4k lines, no `anyhow`)
  after its file splits. About 700 lines.
- Checklist:
  - [ ] steps 1-4 and 6 (step 5 done in `std-sim-gameplay-size`).
- Aliases: `std-simulation`
- Edge notes: `std-sim-gameplay-size` splits the oversize files first (hard edge, same
  crate), and carries the `std-foundations-graph` API dependency.
- Acceptance checks: procedure steps 1-6; `cargo test -p engine-gameplay --locked`;
  `cargo test --workspace --locked`.
- Outcome: pending.
- Handoff notes: none.

## Node std-sim-animation-sequencer: animation and sequencer standards

- Objective: the full procedure for `engine-animation` (2.4k lines) and
  `engine-sequencer` (0.6k); 15 `anyhow` lines; merged because both are small. About 800
  lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-simulation`
- Edge notes: `std-foundations-core` (procedure); `std-foundations-graph` (migrated
  `engine-graph` API used by the animation graph kind).
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p
  engine-animation -p engine-sequencer --locked`; `cargo test --workspace --locked`.
- Outcome: merged as `cdcce15` (PR #43): `engine-animation` and `engine-sequencer` pass
  procedure steps 1-6, one commit per crate, with `thiserror` enums replacing `anyhow`.
- Handoff notes: none.

## Node std-sim-script-size: engine-script file splits

- Objective: procedure step 5 for `engine-script`: `src/graph/compile.rs` (1,609
  lines) and `src/text/instance.rs` (969) split under 800 lines per file, and the VM
  dispatch match in `src/graph/vm.rs` split under 100 lines per function. Estimate:
  about 1,280 moved lines (2,560 counted) plus about 200 for the dispatch split, about
  2,750 counted, mostly moves.
- Checklist:
  - [ ] split `graph/compile.rs` and `text/instance.rs`;
  - [ ] split the VM dispatch match under 100 lines per function.
- Aliases: `std-simulation`
- Edge notes: `std-foundations-core` (procedure); `std-foundations-graph` (migrated
  `engine-graph` API used by visual scripting).
- Acceptance checks: `find crates/engine-script/src -name '*.rs' | xargs wc -l | awk '$1 >
  800 && $2 != "total"'` prints nothing; `cargo test -p engine-script --locked`
  (including the Rhai adversarial suite).
- Outcome: merged as `9f10d36` (PR #42): oversize `engine-script` files and the VM
  dispatch are split, with script semantics, error messages and the Rhai sandbox
  unchanged.
- Handoff notes: behaviour-neutral; `std-sim-script` follows with the rest of the procedure.

## Node std-sim-script: engine-script standards

- Objective: procedure steps 1-4 and 6 for `engine-script` (5.3k lines, no `anyhow`)
  after its file splits. About 600 lines.
- Checklist:
  - [ ] steps 1-4 and 6 (step 5 done in `std-sim-script-size`).
- Aliases: `std-simulation`
- Edge notes: `std-sim-script-size` splits the oversize files and the dispatch match
  first (hard edge, same crate), and carries the `std-foundations-graph` API
  dependency.
- Acceptance checks: procedure steps 1-6; `cargo test -p engine-script --locked`
  (including the Rhai adversarial suite); `cargo test --workspace --locked`.
- Outcome: pending.
- Handoff notes: split into a size node and this lints node in review round 4 (the
  measured size node is about 2,750 counted lines).

## Node std-sim-terrain: terrain, foliage and water standards

- Objective: the full procedure for `engine-terrain` (2.7k lines), `engine-foliage`
  (3.1k) and `engine-water` (2.1k); no oversize files, no `anyhow`: mostly docs and
  markers. About 1,200 lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-simulation`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for the three crates; `cargo test -p
  engine-terrain -p engine-foliage -p engine-water --locked`; `cargo test --workspace
  --locked`.
- Outcome: merged as `afddbde` (PR #46): `engine-terrain`, `engine-foliage` and
  `engine-water` pass the per-crate procedure with behaviour unchanged.
- Handoff notes: none.

## Node std-sim-procedural: PCG and tilemap standards

- Objective: the full procedure for `engine-pcg` (3.3k lines) and `engine-tilemap`
  (1.7k; 1 oversize file). About 1,000 lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-simulation`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p engine-pcg -p
  engine-tilemap --locked`; `cargo test --workspace --locked`.
- Outcome: merged as `e22b159` (PR #48): `engine-pcg` and `engine-tilemap` pass the
  per-crate procedure, with a `PcgError` thiserror enum in `engine-pcg`.
- Handoff notes: none.

## Node std-sim-lod-ml: mesh LOD and ML standards

- Objective: the full procedure for `engine-mesh-lod` (2.0k lines) and `engine-ml`
  (1.0k); no oversize files, no `anyhow`. About 600 lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-simulation`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p engine-mesh-lod
  -p engine-ml --locked`; `cargo test --workspace --locked`.
- Outcome: merged as `f0f2c4c` (PR #49): `engine-mesh-lod` and `engine-ml` pass the
  per-crate procedure, with `MeshLodError` a `#[non_exhaustive]` thiserror enum.
- Handoff notes: none.

## Node ci-release-train: release trains: cheap CI on node PRs, full CI on the train PR

- Objective: cut CI congestion from node pull requests. Node PRs target a release train
  branch `train/<version>` (`train/v0.2.0` now; up to 32 node PRs per train, and the
  train leaves at a 0.x.y increment or when full). Node PRs run only cheap CI; the
  train's single PR into `main` runs the full suite (owner's release-train workflow,
  2026-12-21).
- Checklist:
  - [ ] `.github/workflows/ci.yml`: node PRs into `train/*` run cheap CI only; the train
    PR into `main` runs the full suite;
  - [ ] `.github/workflows/release.yml`: release gating follows the train;
  - [ ] `docs/testing.md`: describe the two CI tiers.
- Aliases: none
- Edge notes: none. The `ci.yml` edits sit beside those of merged nodes; `simd-baseline`
  waits for the train (see its Handoff notes), which is process, not a graph edge.
- Acceptance checks: `gh pr checks 52` shows the cheap set on a node PR into
  `train/v0.2.0` and the full set on the train PR into `main`; `rg -n "train/"
  .github/workflows/ci.yml` shows the branch filter.
- Outcome: PR #52 in review (`ci/release-train`); not merged.
- Handoff notes: when a train's CI fails, one implementer fixes the whole train. Record
  the train's node PRs here when it leaves.

## Node plan-roadmap-sync-2: roadmap bookkeeping sync (PR-to-node mapping)

- Objective: restore exact one-node-per-PR bookkeeping: every merged PR from #22 to #51
  maps to exactly one node, and every node's status and PR cell matches GitHub; add the
  release-train note and the ragdoll follow-up node.
- Checklist:
  - [ ] merged PRs #22-#51 mapped to nodes, with merge SHAs and outcomes;
  - [ ] `simd-baseline` Handoff: waits for the train, ragdoll finding, ownership
    extensions;
  - [ ] `sim-ragdoll-joint-limits` pending node and `ci-release-train` node.
- Aliases: none
- Edge notes: none. Plan maintenance only; touches no product path.
- Acceptance checks: `python docs/plans/check_roadmap.py docs/plans/engine-roadmap.md`
  prints `OK`, and `python docs/plans/check_roadmap.py --self-test
  docs/plans/engine-roadmap.md` prints `SELF-TEST OK`.
- Outcome: pending (this PR, `docs/roadmap-sync-2`); root opens it and fills the PR
  cell.
- Handoff notes: none.

## Node sim-ragdoll-joint-limits: ragdoll spine twist limit holds at rest

- Objective: fix the product fault behind the limp-ragdoll test: under load at rest the
  spine twist limit (±0.3 rad) is violated by 0.17 and 0.63 rad across the fixed pose
  set in `physics_ragdoll.rs`. Make the limit hold within a documented bound.
- Checklist:
  - [ ] measure spine twist and swing in rapier's convention for every pose in the fixed
    set;
  - [ ] choose one option and implement it: stiffer joint-limit softness for ragdoll
    joints in `ragdoll/build.rs`, more solver iterations for ragdolls, or a cone/twist
    limit formulation;
  - [ ] document the bound and the chosen option in `docs/physics-ragdoll.md`.
- Aliases: none
- Edge notes: `std-sim-physics` supplies the procedure. The ragdoll code lives at
  `crates/engine-project/src/simulation/physics/ragdoll/` before the split; if
  `std-project-split-sim-size-3` merges first, these paths move with it, and the
  implementer follows them instead of editing both locations.
- Acceptance checks: `cargo test -p engine-project --test physics_ragdoll --locked`
  passes with the spine twist bound asserted for every fixed pose, with no `-fma` or
  `RUSTFLAGS` workaround; `rg -n "twist" docs/physics-ragdoll.md` shows the bound.
- Outcome: pending.
- Handoff notes: do not disable FMA or add `-fma` for the physics crates: that only
  reselects a lucky sample (see `simd-baseline` Handoff). The test-side measurement fix
  is merged as `test-ragdoll-limit-measure` (PR #51). Evidence: the debugger result
  `simd-baseline/ragdoll-debug` (2026-12-21, not committed).

## Node std-audio-core: engine-audio standards

- Objective: the full procedure for `engine-audio` (9.4k lines, 1 oversize file),
  including its `README.md`. About 1,200 lines.
- Checklist:
  - [ ] steps 1-6; split the oversize file.
- Aliases: `std-audio`
- Edge notes: `std-foundations-core` (procedure). No edge to `std-foundations-graph`:
  `engine-audio`'s graph kind module only constructs `ParamType`/`GraphEdit`, which the
  audit confirmed still compiles.
- Acceptance checks: procedure steps 1-6; `cargo test -p engine-audio --locked`
  (including `acoustic_comb`, `acoustic_band`, `acoustic_cost`).
- Outcome: pending.
- Handoff notes: Paused by the owner until the weekly reset; no PR is open or planned
  until it lifts.

## Node std-audio-acoustics: engine-acoustics standards

- Objective: the full procedure for `engine-acoustics` (8.1k lines, 1 oversize file),
  including `tests/` and `README.md`. About 1,300 lines.
- Checklist:
  - [ ] steps 1-6; split the oversize file; refactor the sweep test with the crate.
- Aliases: `std-audio`
- Edge notes: `std-foundations-core` (procedure); `acoustics-sweep` (done) and
  `acoustics-cathedral` (done) wrote `crates/engine-acoustics/tests/`.
- Acceptance checks: procedure steps 1-6; `cargo test -p engine-acoustics --locked`;
  `cargo test -p engine-acoustics --test sweep --locked`.
- Outcome: pending.
- Handoff notes: none.

## Node std-audio-acoustics-gpu: engine-acoustics-gpu standards

- Objective: the full procedure for `engine-acoustics-gpu` (3.0k lines), including F6
  `// SAFETY:` comments in `src/device.rs`. About 600 lines.
- Checklist:
  - [ ] steps 1-6; F6 comments.
- Aliases: `std-audio`
- Edge notes: `engine-acoustics-gpu` depends on `engine-acoustics`, and its parity suite
  consumes that API, which `std-audio-acoustics` changes (`#[non_exhaustive]`,
  `#[must_use]`).
- Acceptance checks: procedure steps 1-6; acoustics GPU parity suite as in
  `acoustics-cathedral`
  (`cargo test -p engine-acoustics-gpu --locked -- --include-ignored --test-threads=1` on
  the RTX 5080, recorded).
- Outcome: pending.
- Handoff notes: none.

## Node std-audio-voice-video: voice audio and video standards

- Objective: the full procedure for `engine-voice-audio` (1.0k lines) and
  `engine-video` (1.1k); merged as two small crates. About 500 lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-audio`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p
  engine-voice-audio -p engine-video --locked` (Linux runner for cmake).
- Outcome: pending.
- Handoff notes: `video-sprite-streams` depends on this node (`engine-video`).

## Node std-net-core: network and QUIC standards

- Objective: the full procedure for `engine-network` (3.1k lines) and `engine-net-quic`
  (2.3k), including F9: move `engine-network/src/contract.rs` behind a `testing` feature
  (or a test-support crate). About 1,000 lines.
- Checklist:
  - [ ] F9 move of `contract.rs`;
  - [ ] steps 1-6 per crate.
- Aliases: `std-network-platform`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p engine-network
  -p engine-net-quic --locked`; a default build of `engine-network` does not compile
  `contract.rs` (`cargo tree -e features -p engine-network` shows no `testing` by
  default).
- Outcome: pending.
- Handoff notes: `std-steam` follows (its `tests/net.rs` uses the contract).

## Node std-net-nat-voice: NAT traversal and voice transport standards

- Objective: the full procedure for `engine-net-nat` (4.9k lines, 1 oversize file) and
  `engine-net-voice` (1.2k). About 1,000 lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-network-platform`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p engine-net-nat
  -p engine-net-voice --locked`.
- Outcome: pending.
- Handoff notes: none.

## Node std-net-replication: replication and prediction standards

- Objective: the full procedure for `engine-net-replication` (5.1k lines) and
  `engine-net-predict` (3.3k); 1 oversize file. About 1,300 lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-network-platform`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p
  engine-net-replication -p engine-net-predict --locked`.
- Outcome: pending.
- Handoff notes: none.

## Node std-online-size-lobby: engine-online lobby and matchmaking splits

- Objective: procedure step 5 for `crates/engine-online/src/lobby.rs` (1,707 lines)
  and `src/matchmaking.rs` (833): files under 800 lines, functions under 100. Estimate
  (see [size counting](#assumptions)): about 1,240 moved lines, about 2,500 counted,
  mostly moves.
- Checklist:
  - [ ] split `lobby.rs` and `matchmaking.rs` and their functions over 100 lines.
- Aliases: `std-network-platform`
- Edge notes: `std-foundations-core` supplies the procedure. Disjoint files from
  `std-online-size-token` (parallel).
- Acceptance checks: `find crates/engine-online/src/lobby* crates/engine-online/src/matchmaking*
  -name '*.rs' | xargs wc -l` shows no file over 800 lines; `cargo test -p engine-online
  --locked`.
- Outcome: pending.
- Handoff notes: behaviour-neutral.

## Node std-online-size-token: engine-online token, service and protocol splits

- Objective: procedure step 5 for `crates/engine-online/src/token.rs` (1,366 lines),
  `src/service.rs` (1,142) and `src/protocol.rs` (867): files under 800 lines, functions
  under 100. Estimate: about 1,425 moved lines, about 2,850 counted, mostly moves.
- Checklist:
  - [ ] split the three files and their functions over 100 lines.
- Aliases: `std-network-platform`
- Edge notes: `std-foundations-core` supplies the procedure. Disjoint files from
  `std-online-size-lobby` (parallel).
- Acceptance checks: `find crates/engine-online/src/token* crates/engine-online/src/service*
  crates/engine-online/src/protocol* -name '*.rs' | xargs wc -l` shows no file over 800
  lines; `cargo test -p engine-online --locked`.
- Outcome: pending.
- Handoff notes: behaviour-neutral.

## Node std-online: engine-online standards

- Objective: procedure steps 1-4 and 6 for `engine-online` (8.4k lines, no `anyhow`)
  after its file splits. About 800 lines.
- Checklist:
  - [ ] steps 1-4 and 6 (step 5 done in the two size nodes).
- Aliases: `std-network-platform`
- Edge notes: `std-online-size-lobby` and `std-online-size-token` split the oversize
  files first (hard edges, same crate; `clippy::too_many_lines` needs both merged).
- Acceptance checks: procedure steps 1-6; `cargo test -p engine-online --locked`.
- Outcome: pending.
- Handoff notes: split into two size nodes and this lints node in review round 4.

## Node std-steam: engine-steam standards

- Objective: the full procedure for `engine-steam` (9.0k lines, 2 oversize files),
  including F9: the Steam `FakeBackend` behind a `testing` feature. About 1,300 lines.
- Checklist:
  - [ ] `FakeBackend` behind `testing`; `tests/net.rs` uses the moved contract;
  - [ ] steps 1-6.
- Aliases: `std-network-platform`
- Edge notes: `std-net-core` moves `engine_network::contract` behind a feature, which
  `tests/net.rs` uses.
- Acceptance checks: procedure steps 1-6;
  `cargo clippy -p engine-steam --features steam --all-targets --locked -- -D warnings`;
  default `cargo tree -p engine` has no `steamworks`; `cargo test -p engine-steam
  --locked`.
- Outcome: pending.
- Handoff notes: none.

## Node std-locale-text: locale and text standards

- Objective: the full procedure for `engine-locale` (1.8k lines) and `engine-text`
  (4.6k; 1 oversize file). About 1,000 lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-network-platform`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p engine-locale
  -p engine-text --locked`.
- Outcome: pending.
- Handoff notes: none.

## Node std-assets-streaming: assets and streaming standards

- Objective: the full procedure for `engine-assets` (1.5k lines) and `engine-streaming`
  (1.4k); no oversize files, no `anyhow`. About 600 lines.
- Checklist:
  - [ ] steps 1-6 per crate.
- Aliases: `std-network-platform`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6 for both crates; `cargo test -p engine-assets
  -p engine-streaming --locked`.
- Outcome: pending.
- Handoff notes: none.

## Node std-xr: engine-xr standards

- Objective: the full procedure for `engine-xr` (4.9k lines, 1 oversize file, unsafe
  FFI), including F6 `// SAFETY:` comments in `src/vulkan.rs`. About 800 lines.
- Checklist:
  - [ ] F6 comments; steps 1-6.
- Aliases: `std-network-platform`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6; every `unsafe` block in
  `crates/engine-xr/src/vulkan.rs` has a `// SAFETY:` comment; `cargo test -p engine-xr
  --locked`.
- Outcome: pending.
- Handoff notes: the live OpenXR session check stays in `hw-verification`.

## Node std-dlss: engine-dlss standards

- Objective: the full procedure for `engine-dlss` (2.6k lines, 2 oversize files, unsafe
  FFI), including F6 `// SAFETY:` comments in `src/native.rs` and
  `src/framegen/native.rs`. Separate so the DLSS chain waits only on this PR. About 800
  lines.
- Checklist:
  - [ ] F6 comments; steps 1-6.
- Aliases: `std-network-platform`
- Edge notes: `std-foundations-core` supplies the procedure.
- Acceptance checks: procedure steps 1-6; every `unsafe` block in the two files has a
  `// SAFETY:` comment; `cargo test -p engine-dlss --locked`.
- Outcome: pending.
- Handoff notes: `dlss-fg-presentation` depends on this node.

## Node std-errors-contract: remove the anyhow re-export (v0.2.0 contract step)

- Objective: the contract step of the error migration: make the typed alias
  `Result<T, engine_core::Error>` the default and delete the `engine_typed_result` cfg,
  delete `pub use anyhow` and the expand bridge (`Error::from_anyhow`, the
  `impl IntoStdError for anyhow::Error`, `From<Error> for anyhow::Error`, and `lift`,
  which becomes identity and is inlined away) from `engine-core` and drop `anyhow` from
  its `[dependencies]` (it stays a dev-dependency for `tests/error_conversion.rs`);
  engine-core's internals already moved in `std-errors-core`, so nothing else in
  `engine-core` changes. Turn the typed-result CI job into a plain workspace check
  `cargo check --workspace --all-targets --locked` (the first run that type-checks test
  targets under the typed alias), or remove it, and remove `anyhow` from the `engine`
  facade re-exports (`crates/engine/src/lib.rs`), move the template and examples to
  `engine_core::Error`, and mark the v0.2.0 boundary (approved by the user 2026-12-20).
  This is procedure step 1 for `engine-core` and `engine`. One PR (about 900 lines),
  kept whole because the contract flip must be atomic.
- Checklist:
  - [ ] engine-core: alias flip, delete bridge and re-export, drop the dependency;
  - [ ] `engine` facade re-export;
  - [ ] CI job and `check-typed-result.sh` replaced; check-cfg removed;
  - [ ] template, examples (including `examples/first-project/src/lib.rs:3`), README
    sample and docs.
- Aliases: none
- Edge notes: `platform-closeout` (shared `README.md`, whose game-code sample this node
  updates) and `simd-baseline` (writes `templates/game/.cargo/config.toml` and `ci.yml`)
  land first; `render-pipelining-thread` (user priority: the contract sweep rebases over
  the new `app.rs` code, which compiles under both aliases; `render-pipelining-core-split`
  is reached through it); `std-foundations-core` owns `crates/engine-core/` and
  `crates/engine/src/lib.rs` before this node; it consumes the migrated crates from
  every node that migrates errors (the final node of each standards chain, plus
  `std-project-split-project-lints`); until all are done some crate still uses `engine_core::anyhow`.
- Acceptance checks: `rg -n "anyhow" crates/engine-core/src crates/engine/src` prints
  nothing; `rg -n "typed-result|engine_typed_result" crates scripts .github Cargo.toml`
  prints nothing (the check-cfg declarations and the script go too);
  `rg -n "anyhow" templates/game examples --glob '*.rs'` prints nothing; as a final
  guard over every file kind,
  `bash scripts/ci/check-anyhow-reexport.sh crates templates examples README.md` passes
  (today it also fails on `crates/engine-core/README.md`, `crates/engine/src/lib.rs`
  and `examples/{desktop-2d,first-project,native-extension,programmable-world}`;
  `templates/` has no match), and
  `bash scripts/ci/check-anyhow-reexport.sh docs --glob '!**/plans/**'` passes (today
  `docs/architecture.md` and `docs/profiling.md` fail it); the CI job runs both
  instead of its per-crate list; goal 4's `cargo tree` filter prints nothing;
  `cargo test --workspace --locked`; `bash scripts/ci/check-template.sh`;
  `bash scripts/ci/check-desktop-examples.sh`; `docs/using-the-engine.md` describes the
  v0.2.0 change for game code.
- Outcome: pending.
- Handoff notes: root tags v0.2.0 after merge.

## Node std-perf-render: render benchmarks and measured render changes

- Objective: add benchmarks and an allocation counter, then make measured render
  changes: the per-frame view clone and `String` feature keys in
  `render_view_with_visibility`, `&Vec<T>` parameters in `engine-render-pipeline`, and the
  first Hi-Z culling numbers (audit batch 4, F12). About 1,000 lines.
- Checklist:
  - [ ] choose the benchmark harness (criterion or divan; new dev dependency, root
    approval) and add it to `[workspace.dependencies]`;
  - [ ] allocation counter (dev/test support);
  - [ ] before numbers, changes, after numbers;
  - [ ] Hi-Z bench in `crates/engine-render-hiz`.
- Aliases: `std-perf`
- Edge notes: consumes the split render pipeline files from `std-render-pipeline-lints`
  and the migrated Hi-Z crate from `std-render-post-hiz`.
- Acceptance checks: `cargo bench -p engine-render-pipeline` before/after numbers and
  per-frame allocation counts recorded in this node's Outcome; each change shows a
  measured improvement or is reverted; first Hi-Z numbers recorded;
  `cargo test --workspace --locked`.
- Outcome: pending.
- Handoff notes: the render effect nodes make no performance claim without a benchmark
  from this harness.

## Node std-perf-extraction-profile: extraction benchmark and release profile

- Objective: first performance numbers for runtime extraction and a release profile
  chosen by measurement (audit F5 profile). About 600 lines.
- Checklist:
  - [ ] extraction bench in the crate that holds runtime extraction after the split;
  - [ ] measure candidate `[profile.release]` settings; decide `panic = "abort"` only if
    `EngineApp` supervision does not rely on unwinding.
- Aliases: `std-perf`
- Edge notes: consumes the harness from `std-perf-render` and the project crate layout
  from `std-project-split-project-lints`.
- Acceptance checks: extraction numbers recorded in Outcome; the chosen profile's
  numbers recorded; `cargo build --release -p engine-tooling --locked` with the chosen
  profile; `cargo test --workspace --locked`.
- Outcome: pending.
- Handoff notes: none.

## Node simd-baseline: ship with AVX2 and FMA (x86-64-v3)

- Objective: x86_64 builds (Windows, Linux, Intel macOS) target `x86-64-v3` (AVX, AVX2,
  FMA, BMI1/2, F16C, MOVBE) so the compiler vectorizes engine and game code. User
  decision (2026-12-20): AVX is required to ship. AVX-512 is not a baseline (Intel
  hybrid consumer chips disable it). aarch64 (NEON) and wasm32 are unaffected. One PR,
  about 700 lines.
- Checklist (design):
  - [ ] Flags in the repo: `[target.x86_64-pc-windows-msvc]`,
    `[target.x86_64-unknown-linux-gnu]` and `[target.x86_64-apple-darwin]` gain
    `rustflags = ["-C", "target-cpu=x86-64-v3"]` in `.cargo/config.toml` (keeping the
    existing `rust-lld` linker line).
  - [ ] `RUSTFLAGS` replaces config rustflags entirely (Cargo uses one source), so any
    build that sets it silently drops the baseline. CI jobs and scripts stop putting
    `-D warnings` in `RUSTFLAGS` (today `ci.yml` lines 52 and 199): warnings are denied
    through `cargo clippy ... -- -D warnings` and the workspace `[lints]`. Scripts that
    must set `RUSTFLAGS` (`check-typed-result.sh` with `--cfg engine_typed_result`)
    build it through a shared helper, `scripts/ci/rustflags.sh`, which appends
    `-C target-cpu=x86-64-v3` on x86_64 hosts.
  - [ ] Game projects outside the repo, both routes: `templates/game/.cargo/config.toml`
    carries the same three `[target.<triple>]` rustflags, so a game built with plain
    `cargo` gets them; and `engine-tooling`'s compiler passes
    `--config 'target.<triple>.rustflags=["-C", "target-cpu=x86-64-v3"]'` on its cargo
    invocations for generated runtimes and packaging (`engine run`,
    `engine project package`), so older projects without the template config agree. A
    user `RUSTFLAGS` still overrides both; the guard test below catches it in CI, and
    the start-up check catches it nowhere (the binary then simply lacks the baseline).
  - [ ] Start-up CPU check, homed in `engine-cpu`: if `is_x86_feature_detected!` reports
    no `avx2` or `fma`, it returns a clear error ("this CPU does not support AVX2/FMA,
    required by this game"). It runs as the first statement of every `main`: the
    generated runtime `main` that `engine-tooling` emits, the engine CLI `main`, and the
    `engine-desktop` runner entry, not only `Runtime::start`. Residual risk, stated in
    `docs/platforms.md`: compiler-vectorized code that runs before `main` (static
    initializers, the Rust runtime start-up, dynamic-library constructors) can still
    fault with an illegal instruction on such a CPU; packages ship `run.cmd`/`run.sh`
    and the runtime exe, with no baseline-compiled launcher.
  - [ ] macOS: the x86_64 slice of the universal `.app` targets Intel Macs with AVX2 only.
    Rosetta on CI's `macos-26` runner does not report AVX2/FMA, so the packaged x86_64
    slice's start-up check refuses to run there; CI asserts that clean refusal (not an
    illegal-instruction fault) in `scripts/package/smoke-app.sh` under `arch -x86_64`.
    `docs/platforms.md` says so.
- Aliases: none
- Edge notes: `thread-affinity` owns `engine-cpu` (same crate) and supplies the frame
  benchmark this node reruns; `std-errors-core` (done) wrote `ci.yml` and
  `check-typed-result.sh` first. This node writes `crates/engine-tooling/src/compiler/`
  and the desktop runner entry before `std-desktop-errors` and `std-tooling` (recorded
  user-decision exception to refactors-first), `templates/game/` and `ci.yml` before
  `std-errors-contract`, and `release.yml` before `macos-signing`.
- Acceptance checks:
  - `engine-cpu` has a guard test
    `#[cfg(target_arch = "x86_64")] #[test] fn baseline_is_x86_64_v3()` asserting
    `cfg!(target_feature = "avx2") && cfg!(target_feature = "fma")`, and it runs in
    every CI job that builds x86_64 (including the typed-result job and the per-example
    jobs), so a `RUSTFLAGS` override fails CI.
  - `rg -n "RUSTFLAGS: -D warnings" .github/workflows` prints nothing; every
    `RUSTFLAGS=` in `scripts/ci/` goes through `scripts/ci/rustflags.sh`.
  - `cargo rustc -p engine-core --release -- --print cfg` shows `target_feature="avx2"`
    and `target_feature="fma"` for each x86_64 target; a game created from
    `templates/game` and built with `cargo build` shows the same; an `engine-tooling`
    test asserts the generated-runtime and packaging cargo command lines carry the
    `--config 'target.<triple>.rustflags=...'` argument.
  - A unit test covers the check's error path through an injectable feature probe; a
    test or `rg` check shows the check call is the first statement of the generated
    runtime `main`, the engine CLI `main` and the desktop runner entry.
  - Workspace build, clippy and tests pass in CI on all three platforms with the new
    flags; the thread-affinity frame benchmark is rerun with the baseline and its table
    recorded in `docs/threading.md` beside the SSE2 one; `docs/platforms.md` and
    `docs/desktop-packaging.md` state the CPU requirement, the pre-`main` residual risk
    and the Rosetta note (x86_64 slice for Intel Macs with AVX2 only; refused under
    Rosetta).
- Outcome: PR #31 in review (+892/-34 in 23 files, head `38234e0`); record the baseline
  benchmark table here when it merges. It waits for the `train/v0.2.0` release train
  (node `ci-release-train`) and does not merge on its own.
- Handoff notes: GitHub-hosted runners support AVX2. Measure before and after on the
  benchmark scenes; if E cores fall further behind P cores with AVX2, revisit the `auto`
  rules. Debugger finding (`simd-baseline/ragdoll-debug`, 2026-12-21): the CI failure of
  `a_limp_ragdoll` is FMA selecting another chaotic sample of a scenario that already
  fails on main, not a miscompile; `-fma` reproduces the passing sample. The measurement
  fix is merged as `test-ragdoll-limit-measure` (#51); the product fault (spine twist
  limit violated at rest) is node `sim-ragdoll-joint-limits`. Accepted ownership
  extensions: `scripts/ci/check-template.sh` (added to Paths);
  `crates/engine-tooling/src/compiler/workspace.rs` and `native.rs` are already covered
  by `crates/engine-tooling/src/compiler/`.

## Node macos-signing: Developer ID signing and notarisation

- Objective: sign the `.app` (plain and Steam variant) with a Developer ID, notarise
  and staple in `release.yml`, including the library-validation entitlement the
  Steam variant needs ([Steam](../steam.md#macos-signing-outcome)). One small PR, about
  250 lines.
- Checklist:
  - [ ] codesign, notarise and staple steps in `release.yml`;
  - [ ] library-validation entitlement for the Steam variant in
    `crates/engine-tooling/src/packaging/macos.rs`;
  - [ ] docs in `docs/desktop-packaging.md` and `docs/steam.md`.
- Aliases: none
- Edge notes: consumes the finished Steam doc from `platform-closeout` (same file);
  starts after `simd-baseline`, which writes `release.yml` (x86_64 rustflags), and after
  `std-tooling`, which owns `crates/engine-tooling/` (`src/packaging/macos.rs`).
- Acceptance checks: a release run started with
  `gh workflow run release.yml --ref main` with the secrets passes
  `codesign --verify --deep --strict`, `spctl -a -vv` (accepted, Developer ID) and
  `xcrun stapler validate` for both variants.
- Outcome: not started.
- Handoff notes: deferred by the owner 2026-12-20 (no node depends on it, so no edge
  was dropped). Wiring for the secrets exists from P8; reinstating it needs an Apple
  Developer ID certificate and the signing secrets from the user.

## Node hw-verification: hardware-only and account checks

- Objective: run and record the checks no headless test can establish, in one new
  doc this node alone writes: `docs/hardware-verification.md` (a table: ISO date
  first, then check, machine, result pass/fail/not available, notes). Feature docs are
  not edited here. One docs-only PR whose rows come from user-present manual runs (user
  decision).
- Checklist (one row each): OpenXR headset session ([XR](../xr.md)); microphone capture
  test (`engine-voice-audio`, ignored); audible output on a device
  ([audio streaming](../audio-streaming.md)); HDR presentation on an HDR monitor
  ([HDR output](../rendering-hdr-output.md)); interactive editor use and physical
  keyboard, controller and assistive devices ([portable editor](../portable-editor.md),
  [accessibility](../accessibility.md)); DLSS Frame Generation on-screen pacing
  ([DLSS](../dlss.md)); live Workshop subscribe-install-load on App 480 with an item
  carrying `content.json` ([Steam](../steam.md)); Steam closed with
  `steam.required: true`: the Steam-variant runtime exits with code 4 before any window
  or GPU device, and with `required: false` it runs with state `not_running` and exits 0
  (platform plan S3, never run locally; [Steam](../steam.md)); interactive runs on real
  Linux and macOS machines.
- Aliases: none
- Edge notes: consumes the features from `pending-gate` and the Workshop content roots
  and Steam host integration from `steam-input-workshop` and its ancestors.
- Acceptance checks: goal 5; each check above has one row
  (`grep -cE '^\| [0-9]{4}-' docs/hardware-verification.md` is at least 9). The roadmap
  links it; feature docs and `docs/README.md` are not edited by this node.
- Outcome: pending.
- Handoff notes: deferred by the owner 2026-12-20 (no node depends on it, so no edge
  was dropped); reinstate it (status pending) when the user schedules a session.

## Node editor-open-project: editor "Open Project" launcher (optional)

- Objective: `engine editor` with no argument opens a launcher instead of a usage
  error; `engine editor <manifest>` keeps working unchanged. One PR, about 800 lines.
- Checklist (design):
  - [ ] a small eframe launcher in `crates/engine-editor/src/portable/launcher.rs` with a
    recent-projects list, an "Open project..." button using the `rfd` native file dialog
    (dependency allowed by the user 2026-12-20; add to `[workspace.dependencies]`,
    filter `project.json`) and a manifest path field as a fallback, both validated with
    the existing project loader;
  - [ ] choosing a project calls the existing `portable::run` path on the same UI thread
    (or restarts the eframe app with the chosen manifest);
  - [ ] recent list: at most 10 canonical paths in `<user data base>/editor/recent.json`,
    written after a successful open; expose a public accessor for the per-OS user-data
    base (today `pub(crate) fn user_data_base` in
    `engine-project/src/persistence/mod.rs`, or wherever the split put it);
  - [ ] new API `engine_editor::run_launcher(host)`; CLI `editor` accepts zero or one
    argument;
  - [ ] docs.
- Aliases: none
- Edge notes: refactors first (user decision): consumes the standardised
  `engine-editor` from `std-editor` and `engine-tooling`'s CLI from `std-tooling`, and
  the project crate layout (where the user-data base function lives) from
  `std-project-split-core-lints-b` (owns `persistence`).
- Acceptance checks: unit tests for recent-list bounds, de-duplication, missing-file
  pruning and invalid JSON; an egui harness test (as in the graph-editor tests) that
  types a manifest path and opens it (the dialog itself is not driven in tests);
  `engine editor` with no arguments no longer returns the usage error (CLI test in
  `engine-tooling`); `cargo deny --locked check` passes with `rfd`; docs updated in
  `docs/editor.md`, `docs/portable-editor.md` and `docs/commands.md`.
- Outcome: pending.
- Handoff notes: none.

## Node render-pipelining-baseline: design record and baseline timings

- Objective: the architect-first design of render pipelining (see the
  [group intro](#render-pipelining-group-intro)) and the "before" numbers. About 450
  lines.
- Checklist:
  - [ ] a design record in `docs/decisions/` settles: the sync point (engine-core
    Extract plus `extract_scene_frame` / `extract_scene_sprites` on the main thread);
    what moves to the render thread (the scene, the render world or retained records
    plus the delta, and the engine-core Render stage, which runs `present_scene`, encode
    and submit, while the main thread runs the next redraw's ticks; the next sync point
    waits for the previous presentation to release its inputs); one frame of added
    latency; the `pipelined` flag (configurable off: `pipelined: false` keeps today's
    order for tools, tests, headless and editor play); the type-level render/simulation
    separation; the macOS fallback (presenting off the winit main thread: wgpu surfaces
    are `Send`, but macOS Metal presentation needs a host check; fall back to
    `pipelined: false` there if it fails); the render thread joining the `auto` compute
    core set, excluded from the worker count;
  - [ ] runner-level timings per presented frame (fixed ticks, scene extraction,
    `present_scene` CPU time, GPU time, frame time) in `runner.rs`, documented in
    `docs/profiling.md`;
  - [ ] the baseline on a named reference scene (the `programmable-world` example at a
    fixed window size) with today's ordering, recorded in this node's Outcome;
  - [ ] the input-to-photon baseline (moved here from the old handoff note) recorded.
- Aliases: `render-pipelining`
- Edge notes: `std-desktop-lints` owns `crates/engine-desktop/src/runner.rs` until the
  desktop chain finishes (refactors first). No edge to `render-pipelining-core-split`:
  paths do not overlap, so the two run in parallel.
- Acceptance checks: the design record exists and answers each checklist question; the
  baseline timing table and the input-to-photon number are recorded in Outcome;
  `cargo clippy --workspace --all-targets --locked -- -D warnings`,
  `bash scripts/ci/fmt-check.sh` and `cargo test --workspace --locked` pass.
- Outcome: pending.
- Handoff notes: one frame of latency matters for input feel; the after number comes in
  `render-pipelining-thread`.

## Node render-pipelining-core-split: engine-core tick split for a render thread

- Objective: the engine-core half: `EngineApp::tick` is split so that Extract stays on
  the caller and the Render stage plus its `RenderWorld` can run on another thread as a
  `Send` render-world bundle. Render systems are limited by type to render-world data.
  With pipelining off, the existing in-order tick does not change. About 700 lines.
- Checklist:
  - [ ] tick lifecycle in `crates/engine-core/src/app.rs`: Extract as the sync point,
    Render runnable separately;
  - [ ] the type-level restriction of render systems;
  - [ ] `RenderWorld`/system-param ownership changes in `engine-ecs` only if needed;
  - [ ] `docs/architecture.md` tick lifecycle (`### Lifecycle` subsection only).
- Aliases: `render-pipelining`
- Edge notes: `std-foundations-core` owns `crates/engine-core/` and the procedure;
  `std-foundations-leaves` owns `crates/engine-ecs/`, where `RenderWorld` and `World`
  live. `docs/architecture.md`: this node edits only the `### Lifecycle` subsection of
  "ECS and the scheduling model"; `thread-affinity` edits the Layers table and the
  executor paragraph above that subsection, `std-project-split-decision` the Layers
  table (crate layout), so the sections are disjoint and need no edge.
- Acceptance checks: a `compile_fail` doctest or `trybuild` test (dev-dependency named in
  Outcome) proves a render system cannot reach the simulation world; the engine-core
  changes pass `bash scripts/ci/check-typed-result.sh`;
  `cargo test -p engine-core --test determinism --locked` still passes;
  `cargo clippy --workspace --all-targets --locked -- -D warnings`, fmt-check and
  `cargo test --workspace --locked` pass.
- Outcome: merged as `17226ef` (PR #33): `EngineApp::tick` splits into `tick_update` and
  `tick_extract`, and a `Send` `RenderJob` lets the Render stage run on another thread;
  with pipelining off the in-order tick is unchanged.
- Handoff notes: the new code must compile under both result aliases, so
  `std-errors-contract` stays a mechanical sweep.

## Node render-pipelining-thread: desktop render thread overlapped with simulation

- Objective: the desktop half: `present_scene` for redraw K overlaps the fixed ticks of
  redraw K+1; the next sync point waits until presentation releases its inputs. It
  consumes `ExtractionDelta`, carries stop requests and render errors back across the
  thread boundary, keeps pacing, interpolation and DLSS frame generation correct, puts
  the render thread in the `auto` compute set (excluded from the worker count), and
  reports overlapped timings. About 1,400 lines, near the cap.
- Checklist:
  - [ ] render thread in `runner.rs` and `renderer/`;
  - [ ] `ExtractionDelta` consumer in `runtime/retained.rs`;
  - [ ] stop requests and render errors across the boundary;
  - [ ] pacing, interpolation and DLSS frame-generation hand-off;
  - [ ] `pipelined: false` for tools, tests, headless and editor play; macOS fallback;
  - [ ] render-thread placement through `engine-cpu`;
  - [ ] docs: `docs/rendering-architecture.md`, `docs/threading.md`, `docs/profiling.md`.
- Aliases: `render-pipelining`
- Edge notes: `render-pipelining-baseline` (design record, baseline numbers; reaches
  `std-desktop-lints`, owner of the desktop runner and renderer);
  `render-pipelining-core-split` (the split tick); `std-render-pipeline-lints` (the
  render pipeline the thread drives); `std-project-split-project-lints` (owns
  `runtime/retained.rs`); `thread-affinity` (`engine-cpu` placement).
  `dlss-fg-presentation` and every `fx-*` chain root depend on this node: they write the
  same renderer and build on the present thread decided here.
- Acceptance checks: with pipelining on, frame time on the baseline scene is at most
  max(ticks, presentation) + sync wait + 10%, recorded; a determinism test drives the
  redraw path against `OffscreenTarget` or a mock presenter for N redraws with
  pipelining on and off and compares the simulation state hash; stop requests and render
  errors propagate within one presented frame; headless and editor-play runs pass with
  pipelining off; the macOS present check is recorded, pass or fallback taken (a
  hardware run if CI macOS cannot present a surface; note it in Outcome);
  input-to-photon is measured after the change and compared with the baseline;
  `cargo clippy --workspace --all-targets --locked -- -D warnings`, fmt-check and
  `cargo test --workspace --locked` pass.
- Outcome: pending.
- Handoff notes: if the architect pass finds more than about 1,500 lines, split off the
  pacing/interpolation/DLSS hand-off as a follow-on node.

## Node video-sprite-streams: video on 2D sprites

- Objective: decoded video frames as 2D sprite textures, reusing the existing 3D
  material texture-stream contract. One PR, about 700 lines; the scope mirrors the 3D
  path, so it is no longer coarse.
- Checklist:
  - [ ] sprite component field or binding for a stream id;
  - [ ] extraction support;
  - [ ] render-pipeline sprite sampling from the stream texture;
  - [ ] `docs/video.md`.
- Aliases: none
- Edge notes: consumes the video player and texture-stream contract from
  `platform-services`; refactors first: waits for `std-project-split-project-lints`
  (project video adapter and sprite extraction), `std-render-pipeline-lints` (sprite rendering) and
  `std-audio-voice-video` (`engine-video`).
- Acceptance checks: a sprite bound to a video stream shows the decoded frame in a GPU
  readback test (`cargo test -p engine-render-pipeline --locked -- --include-ignored`
  on a GPU runner); seek, pause and EOF behave as they do for 3D streams
  (`cargo test -p engine-project --locked`).
- Outcome: pending.
- Handoff notes: none.

## Node dlss-fg-presentation: DLSS frame-generation presentation

- Objective: the presentation items from "Remaining for renderer integration" in
  [DLSS](../dlss.md): presentation pacing beyond the sleep/vsync baseline on the present
  thread decided by `render-pipelining-thread` (or swapchain timing), an asynchronous
  lifetime replacing the per-frame wait, VSync and frame-rate-limit interaction, and
  latency reduction (Reflex). About 1,200 lines.
- Checklist:
  - [ ] pacing on the present thread;
  - [ ] asynchronous frame-generation lifetime;
  - [ ] VSync and frame-limit interaction;
  - [ ] Reflex.
- Aliases: `dlss-completion`
- Edge notes: `render-pipelining-thread` (same desktop `dlss.rs`, `pacing.rs` and present
  thread; reaches `std-desktop-lints`); `std-dlss` owns `engine-dlss`; `render-round2`
  (done) supplied the temporal and HDR seams.
- Acceptance checks: the FG half of "RR and FG GPU tests on the RTX 5080" (FG pacing and
  lifetime GPU test, `cargo test -p engine-desktop --locked -- --include-ignored` run
  locally and recorded with the user present); explicit unsupported errors on other
  hardware for FG paths (`cargo test -p engine-dlss --locked`); workspace clippy and
  tests pass in CI (`cargo clippy --workspace --all-targets --locked -- -D warnings`,
  `cargo test --workspace --locked`).
- Outcome: pending.
- Handoff notes: none.

## Node dlss-fg-context-params: FG-only context and evaluate parameters

- Objective: the remaining FG integration items from [DLSS](../dlss.md): a context that
  does not need the SR runtime for FG-only use; `OutputReal`, UI-alpha recomposition,
  `NotRenderingGameFrames`, HDR and dynamic-resolution parameters (this lifts the HDR
  gate on FG); hardware validation of the replayable overlay/final-composite
  integration. About 800 lines.
- Checklist:
  - [ ] FG-only context;
  - [ ] the evaluate parameters listed above;
  - [ ] overlay/final-composite hardware validation.
- Aliases: `dlss-completion`
- Edge notes: the same `engine-dlss` and desktop `dlss.rs` paths as
  `dlss-fg-presentation`.
- Acceptance checks: FG GPU tests on the RTX 5080 for the FG-only context and the
  HDR/UI-alpha paths (`cargo test -p engine-desktop --locked -- --include-ignored`,
  local run recorded); explicit unsupported errors on other hardware
  (`cargo test -p engine-dlss --locked`); workspace clippy and tests pass in CI
  (`cargo clippy --workspace --all-targets --locked -- -D warnings`,
  `cargo test --workspace --locked`).
- Outcome: pending.
- Handoff notes: none.

## Node dlss-linux-iq-validation: Linux FG packaging and image-quality validation

- Objective: Linux FG runtime packaging (`libnvidia-ngx-dlssg.so.<ver>`, currently
  unvalidated) and image-quality validation (disocclusion, transparency, UI, camera
  motion) as recorded captures or metric tests. About 450 lines.
- Checklist:
  - [ ] Linux runtime lookup and bundling;
  - [ ] image-quality capture set.
- Aliases: `dlss-completion`
- Edge notes: the same `engine-dlss` paths and the finished FG parameters from
  `dlss-fg-context-params`; `std-tooling` owns `crates/engine-tooling/`, where the Linux
  FG runtime bundling goes (`src/packaging/appimage.rs` and `archive.rs` only, so it
  shares no file with `macos-signing`, which owns `src/packaging/macos.rs`). Do not
  edit `src/packaging/mod.rs` here: `macos-signing` is owner-deferred, and an edge to it
  would block this node; if `mod.rs` must change, `macos-signing` rebases over this node
  when the owner reinstates it).
- Acceptance checks: packaging tests pass in CI (`cargo test -p engine-tooling --locked
  packaging`); hardware evidence on the RTX 5080 (Linux FG run and image-quality set,
  `cargo test -p engine-desktop --locked -- --include-ignored`) recorded with the user
  present; unsupported errors elsewhere (`cargo test -p engine-dlss --locked`).
- Outcome: pending.
- Handoff notes: none.

## Node dlss5-neural: DLSS 5 neural rendering

- Objective: integrate neural rendering only through an official SDK. Size unknown
  until an SDK exists; re-plan into PR nodes when it unblocks.
- Checklist:
  - [ ] re-plan when unblocked.
- Aliases: none
- Edge notes: writes `crates/engine-dlss` after the last node of the DLSS chain
  (`dlss-linux-iq-validation`); when `dlss-ray-reconstruction` is refined, add an edge
  from its last node too.
- Acceptance checks: to be defined at re-plan; at least `cargo test -p engine-dlss
  --locked` and an RTX 5080 run recorded with the user present.
- Outcome: blocked.
- Handoff notes: revisit when NVIDIA publishes the SDK and the user has runtime and
  model access; do not infer its ABI.

## Node fx-atmosphere-luts: atmosphere LUTs and sunlight reddening

- Objective: precomputed transmittance, multi-scattering and sky-view LUTs in place of
  the brute-force per-pixel march (fixes skies and twilight that are too dark), plus
  extinction reddening of direct sunlight on surfaces
  ([atmosphere](../rendering-atmosphere.md)). About 1,100 lines.
- Checklist:
  - [ ] transmittance, multi-scattering and sky-view LUT passes;
  - [ ] sky and sun shading from the LUTs;
  - [ ] extinction reddening of direct sunlight.
- Aliases: `render-effects-followups`
- Edge notes: `render-pipelining-thread` (same renderer and present thread; reaches the
  desktop chain); `std-render-pipeline-lints` and `std-render-shaders` (render pipeline
  and WGSL); `std-project-split-project-lints` (effects authored and extracted in the project crates);
  `render-round2` (done; `OpaqueEffects` stage and effect passes).
- Acceptance checks: per-effect GPU readback tests in the style of the existing `gpu_*`
  suites (LUT readback, sky radiance against reference values); no performance claim
  without a `std-perf` benchmark.
  The new tests live in `crates/engine-render-pipeline/tests/gpu_atmosphere.rs` (ignored
  without a GPU): `cargo test -p engine-render-pipeline --test gpu_atmosphere --locked --
  --include-ignored --test-threads=1` passes on the RTX 5080 (local run, recorded in
  the PR) and `cargo test -p engine-render-pipeline --locked` passes in CI.
- Outcome: pending.
- Handoff notes: `fx-clouds-lighting` consumes the transmittance LUT.

## Node fx-atmosphere-integration: atmosphere in lighting, IBL and transparency

- Objective: aerial perspective on transparent surfaces; the sky feeding ambient, IBL
  and reflections; more than the first directional light. About 900 lines.
- Checklist:
  - [ ] aerial perspective in the transparent pass;
  - [ ] sky into ambient, IBL and reflections;
  - [ ] multiple directional lights.
- Aliases: `render-effects-followups`
- Edge notes: consumes the LUTs from `fx-atmosphere-luts` and writes the same atmosphere
  module.
- Acceptance checks: a GPU readback test for each item; no performance claim without a
  `std-perf` benchmark.
  The new tests live in `crates/engine-render-pipeline/tests/gpu_atmosphere.rs` (ignored
  without a GPU): `cargo test -p engine-render-pipeline --test gpu_atmosphere --locked --
  --include-ignored --test-threads=1` passes on the RTX 5080 (local run, recorded in
  the PR) and `cargo test -p engine-render-pipeline --locked` passes in CI.
- Outcome: pending.
- Handoff notes: `fx-fog-volumes-transparency` and then `fx-decals-material-response`
  follow because they also write the transparent pass (`src/builtin/mesh.rs`);
  `fx-clouds-lighting` follows because it also writes `src/wgsl/lighting.wgsl`.

## Node fx-fog-froxel: froxel fog with shadowed in-scatter

- Objective: a froxel grid with shadowed in-scatter and light shafts, more than the first
  directional light, more than one noise octave ([fog](../rendering-fog.md)). About
  1,300 lines.
- Checklist:
  - [ ] froxel grid and integration;
  - [ ] shadowed in-scatter and light shafts;
  - [ ] multiple lights; noise octaves.
- Aliases: `render-effects-followups`
- Edge notes: the same upstream edges as the other effect chain roots (see
  `fx-atmosphere-luts`); runs in parallel with the atmosphere and particles
  chains (no overlapping paths); `fx-decals-material-response` comes after this chain.
- Acceptance checks: GPU readback tests (a shadowed in-scatter shaft visible behind an
  occluder, multi-light contribution); no performance claim without a `std-perf`
  benchmark.
  The new tests live in `crates/engine-render-pipeline/tests/gpu_fog.rs` (ignored
  without a GPU): `cargo test -p engine-render-pipeline --test gpu_fog --locked --
  --include-ignored --test-threads=1` passes on the RTX 5080 (local run, recorded in
  the PR) and `cargo test -p engine-render-pipeline --locked` passes in CI.
- Outcome: pending.
- Handoff notes: none.

## Node fx-fog-volumes-transparency: fog volumes and fogged transparency

- Objective: authored fog volumes; fogging of transparent geometry and the water
  surface; reflections fogged by the full view path instead of the reflecting-surface
  distance only. About 900 lines.
- Checklist:
  - [ ] fog-volume component and extraction in the project crate;
  - [ ] fog in the transparent pass (`src/builtin/mesh.rs`) and in water-surface and
    underwater shading (`crates/engine-world-render/src/water/`);
  - [ ] full-path reflection fog.
- Aliases: `render-effects-followups`
- Edge notes: builds on the froxel grid from `fx-fog-froxel` (same fog module);
  `fx-atmosphere-integration` writes the transparent pass first (same path);
  `std-render-world` owns `crates/engine-world-render/`, whose `src/water/` shaders this
  node changes.
- Acceptance checks: a GPU readback test for each item; no performance claim without a
  `std-perf` benchmark.
  The new tests live in `crates/engine-render-pipeline/tests/gpu_fog.rs` (ignored
  without a GPU): `cargo test -p engine-render-pipeline --test gpu_fog --locked --
  --include-ignored --test-threads=1` passes on the RTX 5080 (local run, recorded in
  the PR) and `cargo test -p engine-render-pipeline --locked` passes in CI.
- Outcome: pending.
- Handoff notes: none.

## Node fx-clouds-lighting: cloud curvature, shadows and sun transmittance

- Objective: planet curvature, cloud shadows on the ground, light shafts, and sun
  transmittance and planet occultation ([clouds](../rendering-clouds.md)). About 1,100
  lines.
- Checklist:
  - [ ] planet curvature;
  - [ ] ground cloud shadows and light shafts;
  - [ ] sun transmittance from the atmosphere LUT; occultation.
- Aliases: `render-effects-followups`
- Edge notes: sun transmittance consumes the transmittance LUT from `fx-atmosphere-luts`;
  the upstream render-pipelining, render-pipeline and project-split edges are reached
  through it. `fx-atmosphere-integration` writes `src/wgsl/lighting.wgsl` first (same
  path: the ground cloud-shadow term goes into it).
- Acceptance checks: GPU readback tests (ground shadow under a cloud, curvature at the
  horizon); no performance claim without a `std-perf` benchmark.
  The new tests live in `crates/engine-render-pipeline/tests/gpu_clouds.rs` (ignored
  without a GPU): `cargo test -p engine-render-pipeline --test gpu_clouds --locked --
  --include-ignored --test-threads=1` passes on the RTX 5080 (local run, recorded in
  the PR) and `cargo test -p engine-render-pipeline --locked` passes in CI.
- Outcome: pending.
- Handoff notes: none.

## Node fx-clouds-temporal-weather: reprojected clouds, weather and noise

- Objective: reduced-resolution march with temporal reprojection; weather; curl/erosion
  noise; correct interaction with transparent geometry (neither covered nor hidden
  wrongly). About 1,200 lines.
- Checklist:
  - [ ] reduced-resolution march and reprojection;
  - [ ] weather authoring in the project crate;
  - [ ] curl/erosion noise;
  - [ ] transparency ordering.
- Aliases: `render-effects-followups`
- Edge notes: the same clouds module as `fx-clouds-lighting`.
- Acceptance checks: GPU readback tests (reprojected result within tolerance of a
  full-resolution reference, transparency ordering); no performance claim without a
  `std-perf` benchmark (the reduced-resolution march is a performance feature, so any
  speedup claim needs one).
  The new tests live in `crates/engine-render-pipeline/tests/gpu_clouds.rs` (ignored
  without a GPU): `cargo test -p engine-render-pipeline --test gpu_clouds --locked --
  --include-ignored --test-threads=1` passes on the RTX 5080 (local run, recorded in
  the PR) and `cargo test -p engine-render-pipeline --locked` passes in CI.
- Outcome: pending.
- Handoff notes: if the transparency fix must edit the transparent pass itself, add an
  edge to `fx-fog-volumes-transparency` (same path) before starting.

## Node fx-particles-gpu-pools: particle indirect draw, sorting and origin shift

- Objective: simulation and draw plumbing: GPU alive-count indirect draw, sorting, and
  floating-origin translation of live pools ([particles](../rendering-particles.md)).
  About 900 lines.
- Checklist:
  - [ ] alive-count indirect draw;
  - [ ] sorting;
  - [ ] floating-origin translation of live pools.
- Aliases: `render-effects-followups`
- Edge notes: the same upstream edges as the other effect chain roots (see
  `fx-atmosphere-luts`).
- Acceptance checks: GPU readback tests (indirect draw count matches the live count,
  sorted order, pool positions after an origin shift); no performance claim without a
  `std-perf` benchmark.
  The new tests live in `crates/engine-render-pipeline/tests/gpu_particles.rs` (ignored
  without a GPU): `cargo test -p engine-render-pipeline --test gpu_particles --locked --
  --include-ignored --test-threads=1` passes on the RTX 5080 (local run, recorded in
  the PR) and `cargo test -p engine-render-pipeline --locked` passes in CI.
- Outcome: pending.
- Handoff notes: none.

## Node fx-particles-shading: particle collisions, soft particles, textures, lighting

- Objective: scene-depth collisions, soft particles, textures, lighting. About 1,100
  lines.
- Checklist:
  - [ ] scene-depth collisions;
  - [ ] soft particles;
  - [ ] textures and lighting (project authoring).
- Aliases: `render-effects-followups`
- Edge notes: the same particles module, building on the sorted indirect path from
  `fx-particles-gpu-pools`.
- Acceptance checks: a GPU readback test for each item; no performance claim without a
  `std-perf` benchmark.
  The new tests live in `crates/engine-render-pipeline/tests/gpu_particles.rs` (ignored
  without a GPU): `cargo test -p engine-render-pipeline --test gpu_particles --locked --
  --include-ignored --test-threads=1` passes on the RTX 5080 (local run, recorded in
  the PR) and `cargo test -p engine-render-pipeline --locked` passes in CI.
- Outcome: pending.
- Handoff notes: none.

## Node fx-decals-material-response: decal normal and roughness response

- Objective: decals change normal and roughness response ([decals](../rendering-decals.md)),
  which needs a material target the forward renderer lacks. About 1,000 lines.
- Checklist:
  - [ ] architect decision first: a thin normal/roughness pre-pass target or decals
    applied in forward shading;
  - [ ] implement the chosen target and decal response.
- Aliases: `render-effects-followups`
- Edge notes: the same upstream edges as the other effect chain roots (see
  `fx-atmosphere-luts`). It writes `src/targets.rs` (no other effect node does) and, for
  the forward-shading option, `src/builtin/mesh.rs`, which `fx-atmosphere-integration`
  and `fx-fog-volumes-transparency` write first; it follows the last of them,
  `fx-fog-volumes-transparency`.
- Acceptance checks: a GPU readback test showing changed normal and roughness response
  under a decal; no performance claim without a `std-perf` benchmark.
  The new tests live in `crates/engine-render-pipeline/tests/gpu_decals.rs` (ignored
  without a GPU): `cargo test -p engine-render-pipeline --test gpu_decals --locked --
  --include-ignored --test-threads=1` passes on the RTX 5080 (local run, recorded in
  the PR) and `cargo test -p engine-render-pipeline --locked` passes in CI.
- Outcome: pending.
- Handoff notes: none.

## Done node bodies

Merged PR nodes first, then the pre-rule history (several merges each; condensed, SHAs kept).

## Node standards-batch-0: lint inheritance, cargo-deny, advisories, CI

- Objective: audit batch 0: every crate inherits workspace package metadata and lints
  (`engine-desktop`, `engine-project`, `engine-tooling` gain `[lints] workspace = true`),
  `deny.toml` with a CI `supply-chain` job (`cargo deny --locked check`), advisory and
  yanked-crate bumps (`serde_json`, `tokio`, `serde` and five others), an
  all-features Clippy step on Linux, and `docs/coding-standards.md`.
- Acceptance checks: PR #15 checks all green (`gh pr checks 15`);
  `cargo deny --locked check` passes; `cargo clippy --workspace --all-targets
  --all-features --locked -- -D warnings` passes on the Linux runner (it covers
  `engine-voice-audio`, which needs cmake).
- Handoff notes: Miri is deliberately not added (every `unsafe` is FFI or a wgpu
  device opt-in); recorded in the standards doc. Not covered by batch 0 and still
  open: audit F5 floating versions (`bytemuck = "1"`, `base64 = "0.22"`,
  `regex = "1"`) and F11 single module layout (rule recorded; migration happens on
  touch). F11 stray untracked files: resolved 2026-12-20 (deleted from the main
  checkout).
  The full test suite after the dependency bumps runs only in CI.
- Outcome: merged as `bb113e2` (PR #15, head `d5a3f78`); all 14 CI checks green,
  including Linux all-features Clippy and cargo-deny. CI fixes on the way: ab_glyph
  0.2.33 lock, `engine_network::tls::ring_provider` with one documented
  `#[allow(deprecated)]`, a Windows-only import in `content_roots.rs`, and
  `--keep-going` on the Clippy step. It also moved the yanked `serde =1.0.229` pins.

## Node std-errors-core: error strategy decision and engine-core expand step (audit batch 1, F1)

- Objective: decide the error type per layer and complete the expand step in
  `engine-core`, so downstream crates can migrate without breaking.
- Edge notes: consumes from `standards-batch-0` the lint inheritance and the errors
  rule in `docs/coding-standards.md`.
- Decision (option A confirmed by the plan owner; alternatives compared on standards
  R6/D5/D9, game-code breakage, migration cost):
  - A (chosen): each library crate exposes a `thiserror` error enum;
    `engine_core::Error` is the engine-wide carrier (see the design of record below);
    `engine_core::Result<T>` = `Result<T, engine_core::Error>` after the contract step;
    `anyhow` stays only in `engine-tooling` and the `engine-desktop` runner, which
    convert with `IntoStdError::into_std` (below).
  - B: keep `pub use anyhow::{self, Result}` (no migration; fails R6 and D5). Rejected.
  - C: one workspace-wide error enum. Rejected: couples every crate to every other
    crate's failure modes.
- Design of record for `engine_core::Error` (decided by the plan owner 2026-12-20,
  plan-gate round 3), anyhow-style:
  - A blanket `impl<E: std::error::Error + Send + Sync + 'static> From<E> for Error`,
    so `?` on any crate's `thiserror` enum converts into `engine_core::Error` without
    per-crate `From` impls (engine-core cannot depend on downstream crates). This keeps
    game code's `?` ergonomics unchanged at the alias switch. The blanket `from`
    unwraps instead of re-wrapping an adapter that carries an `engine_core::Error`, so
    `kind()` survives a tooling-to-core round trip (`Error` -> `into_std()` -> `?` back
    into `engine_core::Result`): it downcasts in place, so `e` is never moved into a box
    it cannot be recovered from without `unwrap` (`let mut slot = Some(e);` then
    `(&mut slot as &mut dyn Any).downcast_mut::<Option<StdErrorAdapter>>()
    .and_then(Option::take)`; `E: 'static`), then downcasts the adapter's inner
    `Box<dyn std::error::Error + Send + Sync>` to the private `ErrorBox` (below) and
    returns the original `Error`; otherwise it wraps what remains in `slot`, with no
    `unwrap`. Known limit: through the expand bridge (`lift`'s default arm,
    `IntoStdError for anyhow::Error` and `From<Error> for anyhow::Error`) the inner box is anyhow's, so default builds fall
    back to wrapping and lose `kind()`; the round-trip test covers the typed path.
  - `Error` therefore does not implement `std::error::Error` (that would overlap the
    blanket impl with `From<T> for T`). It exposes `kind()` (a `#[non_exhaustive]`
    `ErrorKind` enum), `source()` and `chain()` over the wrapped error,
    `as_dyn_error() -> &(dyn std::error::Error + Send + Sync + 'static)`, and
    `Deref`/`AsRef` to that trait object, plus `Display` and `Debug`.
  - A context extension trait (`engine_core::Context`, `.context(..)` and
    `.with_context(..)` on `Result<T, E>` and `Option<T>`) and `Error::msg(..)` for
    ad-hoc messages, replacing `anyhow!`/`bail!`/`ensure!` at migrated call sites.
  - No `From<anyhow::Error>`: it would conflict with the blanket impl under coherence
    rules (anyhow may implement `std::error::Error` upstream). During the expand phase
    an inherent `Error::from_anyhow(anyhow::Error)` bridges the few places that need it;
    `std-errors-contract` deletes it.
  - Outbound conversion, because `Error` is not `std::error::Error` and so `?` from
    `engine_core::Result` into `anyhow::Result` (or any `E: std::error::Error` sink)
    does not compile: a public trait
    `engine_core::IntoStdError { fn into_std(self) -> StdErrorAdapter; }`, where
    `engine_core::StdErrorAdapter` wraps a `Box<dyn std::error::Error + Send + Sync>`
    (for an `engine_core::Error`, a boxed private `ErrorBox(Error)` that implements
    `std::error::Error`, so the blanket `from` above can downcast it back; for an
    `anyhow::Error` in the bridge, anyhow's own box, which wraps as usual) and
    implements `std::error::Error` (`Display` and `Debug` from the wrapped error,
    `source()` delegating to it, so the whole source chain survives). The return type
    is the adapter, not the bare box, because a `Box<dyn Error>` does not itself
    implement `std::error::Error` and so would not convert into `anyhow::Error` with
    `?`. `IntoStdError` is implemented permanently for `engine_core::Error` and, in the
    expand bridge only, for `anyhow::Error` (through anyhow's
    `From<anyhow::Error> for Box<dyn StdError + Send + Sync>`), so one call-site
    pattern type-checks whichever alias is active. Also permanent:
    `impl From<Error> for Box<dyn std::error::Error + Send + Sync + 'static>`
    (coherent: `Error` is local and does not implement `std::error::Error`). Code that
    keeps `anyhow` (`engine-tooling`, the `engine-desktop` runner, for example
    `self.tick(..)?` in `crates/engine-desktop/src/runner.rs:513`, and tests returning
    `anyhow::Result`) calls engine-core with `.map_err(IntoStdError::into_std)?`
    (trait imported from `engine_core`), valid under both aliases: by default it
    converts the `anyhow::Error` that `EngineApp` returns, under `engine_typed_result` the
    `engine_core::Error`.
  - A rustc cfg `engine_typed_result` (set through `RUSTFLAGS`; never a Cargo feature,
    because `--all-features` would flip the alias for every crate, as PR #19's CI
    showed; its check-cfg is declared in `[workspace.lints.rust]` and in the crates
    that opt out of workspace lints) switches `engine_core::Result` to the
    typed alias early, so migrated crates prove they compile under both aliases.
  - `engine-core`'s own internals move off `anyhow` in this node, so the cfg flips
    the real API: `crates/engine-core/src/app.rs` (today
    `use anyhow::{Result, anyhow, bail, ensure};`, so `EngineApp::startup`, `tick`,
    `run_fixed`, `shutdown`, `set_profile_capacity` and the `post_update` closure type
    of `tick_with_post_update` are `anyhow::Result` whatever the cfg) and
    `src/profile.rs` use
    `crate::Result`, `Error::msg` and `Context`. Internal helpers return
    `std::result::Result<T, Error>`; where a value crosses into `crate::Result`, a
    crate-private, cfg-switched `fn lift(Error) -> <the alias's error type>`
    converts it (identity under `engine_typed_result`, `anyhow::Error::from(e.into_std())`
    otherwise), so the same source compiles under both aliases. The only `anyhow`
    left in `crates/engine-core/src` after this node is the expand bridge:
    `pub use anyhow`, the default alias, `Error::from_anyhow`, the
    `IntoStdError for anyhow::Error` impl, the `cfg(not(engine_typed_result))`
    `From<Error> for anyhow::Error` impl and the default arm of `lift`.
    `engine_core::prelude` re-exports `Error`, and `Context` only under the name
    `ContextExt`, so ours shadows bevy's glob `ContextExt` in game modules while an
    explicit `use bevy_ecs::error::ContextExt;` still replaces it cleanly for code that
    wants bevy's version for `BevyError`; code that names the trait uses
    `engine_core::Context` (decided 2026-12-20 at the std-errors-core gate).
- Compatibility: breaking for game code that names `anyhow` through `engine_core`
  (`PlayHost` and `configure` return `engine_core::Result`). The user approved the
  v0.2.0 boundary on 2026-12-20. Expand, migrate, contract: this node only adds
  `engine_core::Error`, the context trait, the outbound conversion and the
  `engine_typed_result` cfg, and moves engine-core's internals onto `crate::Result`;
  by default `engine_core::Result` stays
  `anyhow::Result` and `pub use anyhow` stays, so no existing crate or game breaks
  (for example `engine_core::anyhow::bail!` in `engine-editor/src/lib.rs`). Each `std-*`
  node migrates its crates to their own error types; `std-errors-contract` makes the
  typed alias the default and deletes the expand bridge (`Error::from_anyhow`, the
  `IntoStdError for anyhow::Error` impl, `From<Error> for anyhow::Error`, the default
  arm of `lift`), the re-export and the `engine_typed_result` cfg. The step 1 `rg`
  check of each crate tracks migration progress.
- Acceptance checks: decision recorded in `docs/coding-standards.md` (Errors section)
  with the rejected options; `rg -n "pub struct Error|pub enum ErrorKind" crates/engine-core/src`
  finds the new type; `rg -n "impl std::error::Error for Error" crates/engine-core/src`
  prints nothing; a compile test in `crates/engine-core/tests/error_conversion.rs`
  defines a foreign `thiserror` enum, returns it through `?` from a function returning
  `Result<T, engine_core::Error>`, and asserts `kind()`, `chain()` and the context
  message; the same file (with `anyhow` as an engine-core dev-dependency) returns that
  error through `.map_err(IntoStdError::into_std)?` from a function returning
  `anyhow::Result`, asserting that `anyhow::Error::chain` still yields the context
  message and the foreign enum, and through `?` into
  `Result<T, Box<dyn std::error::Error + Send + Sync>>`; a round trip
  `let back: engine_core::Error = err.into_std().into();` asserts `back.kind()` equals
  the original `kind()` and the message is unchanged (no extra wrapping layer in
  `chain()`);
  `rg -n "use anyhow::.*Result" crates/engine-core/src` prints nothing;
  a `#[cfg(engine_typed_result)]` test in `crates/engine-core/tests/` builds an
  `EngineApp`, binds `let ok: Result<(), engine_core::Error> = app.tick(dt);` and
  asserts it is `Ok`, then calls
  `app.tick_with_post_update(dt, |_| Err(engine_core::Error::msg("boom")))` and asserts
  the typed error's message, so the typed check exercises the real `EngineApp` API;
  in the same file, a twin pair applies the prescribed call-site pattern to an
  `EngineApp` result from a function returning `anyhow::Result`:
  `app.tick_with_post_update(dt, failing).map_err(IntoStdError::into_std)?`, where
  `failing` returns `Err(engine_core::Error::msg("boom"))` in the
  `#[cfg(engine_typed_result)]` variant and `Err(anyhow::anyhow!("boom"))` in the
  `#[cfg(not(engine_typed_result))]` variant, each asserting the anyhow error's
  message is `boom`, so the pattern is proven under both aliases by
  `cargo test -p engine-core --locked` and the `engine_typed_result` run;
  `RUSTFLAGS="--cfg engine_typed_result" cargo test -p engine-core --locked` passes;
  `scripts/ci/check-typed-result.sh` and `scripts/ci/check-anyhow-reexport.sh` exist
  and run in the CI job (see below); `bash scripts/ci/check-anyhow-reexport.sh
  crates/engine-editor crates/engine-tooling examples/first-project` fails while those
  users remain, as they do at this node's completion (it must catch the rustfmt-split and `core::{..}` imports listed in
  the `std-editor` and `std-tooling` checklists) and `bash scripts/ci/check-anyhow-reexport.sh
  crates/engine-ecs` passes;
  `rg -n "pub type Result" crates/engine-core/src` shows the `anyhow` alias by default;
  `cargo test --workspace --locked`;
  `bash scripts/ci/check-template.sh`; `bash scripts/ci/check-desktop-examples.sh`;
  `cargo clippy --workspace --all-targets --locked -- -D warnings`.
- Typed-result CI job: `scripts/ci/check-typed-result.sh` runs
  `RUSTFLAGS="--cfg engine_typed_result" cargo check -p engine-core --all-targets --locked` (engine-core
  has no engine dev-dependencies, so `--all-targets` builds no unmigrated crate),
  then `RUSTFLAGS="--cfg engine_typed_result" cargo check -p <crate> --lib --locked`
  for every crate that has finished the procedure (marker: its `src/lib.rs` matches
  `rg -U -q 'deny\(\s*missing_docs'`). The crate list is computed from that marker,
  so parallel `std-*` nodes never edit a shared list. Every run prints the marked crate
  list and the count of unmarked workspace crates (from `cargo metadata --no-deps`), so
  the CI log shows migration progress without a shared list. Migrated crates are checked
  `--lib` only: the `RUSTFLAGS` cfg reaches every crate in the build graph, and
  `--all-targets` adds dev-dependencies to that graph (for example `engine-ui-render`
  and `engine-steam` dev-depend on `engine-desktop`), so a migrated crate would fail on
  an unmigrated dev-dependency until
  `std-desktop-lints` lands. Test, example and bench targets get the typed check only
  in `std-errors-contract`'s workspace run. A workspace-wide
  `RUSTFLAGS="--cfg engine_typed_result" cargo check --workspace` cannot pass before the
  contract step, because unmigrated crates still use `anyhow::bail!` with
  `engine_core::Result`; it becomes the contract node's check. If a marked crate's
  `--lib` check fails only because an unmigrated normal dependency uses `anyhow`,
  record the missing edge here (dev-dependency failures are not edges; the `--lib`
  scope excludes them).
- Re-export guard, the single source of truth for finding users of the
  `engine_core::anyhow` re-export (no other node repeats the pattern):
  `scripts/ci/check-anyhow-reexport.sh [paths...]` runs
  `rg -U -n 'engine_core::(\{[^}]*)?anyhow|engine(::core)?::(\{[^}]*)?anyhow' "$@"`
  and exits non-zero on any match (and on an `rg` error), zero when `rg` finds
  nothing. Multiline mode catches rustfmt-split groups such as
  `use engine_core::{\n    anyhow,` and `engine::core::{..}` imports; extra `rg`
  arguments pass through (for example `--glob '!**/plans/**'`). The typed-result CI job
  calls it with the directory of every marked crate except `engine-core` and `engine`
  (exempt until the contract step).
- Outcome: merged as `6e9859b` (PR #19); the typed-result CI job and both scripts run on
  `main`.

## Node acoustics-cathedral: 8 bands, diffraction, 64 taps

- Objective: move acoustics from 4 to 8 octave bands (63 Hz-8 kHz) with migration of
  4-band documents and materials, edge diffraction of the direct path (first and
  second order), up to 64 early-reflection taps with exact tap timing, and FFT
  comb-filter tests through the real mixer.
- Edge notes: `advanced-engine` supplies the acoustics crates, the parameter
  publisher and the band contract this node widens. `standards-batch-0` is a
  merge-order edge (both edit `crates/engine-acoustics/Cargo.toml`), satisfied: PR #15
  merged as `bb113e2` and this branch merged `main` at `61efd64`.
  `std-project-split-seams-paths`, `std-mcp-split` and `std-audio-acoustics` wait for this node
  because it writes `crates/engine-project/src/acoustics*`,
  `crates/engine-mcp/{src/tools,tests}/acoustics.rs` and the audio crates.
- Acceptance checks (on the PR head):
  - `cargo test -p engine-audio --locked` (includes `acoustic_comb`, `acoustic_band`,
    `acoustic_cost`), `cargo test -p engine-acoustics --locked` (includes
    `diffraction`, `image_sources`), `cargo test -p engine-project --test acoustics --locked`,
    `cargo test -p engine-mcp --test acoustics --locked`.
  - GPU parity on the RTX 5080:
    `cargo test -p engine-acoustics-gpu --locked -- --include-ignored --test-threads=1`.
  - A 4-band material list and a version-1 acoustic world document load and map to 8
    bands as documented in [acoustics](../acoustics.md) (covered by `world.rs` tests).
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`;
    `bash scripts/ci/fmt-check.sh`; PR CI green on all three OSes.
- Outcome: merged as `ce268cc` (PR #18, head `61efd64`); all 14 CI checks green.
  Release cost (acceptance 23): 32 voices x 8 taps 112/126 ms static/moving, 8 x 64
  taps 66/85 ms (budget 150 ms). Diffraction worst step at the default source radius:
  screen 0.04 dB, pillar 0.07 dB. Reviewed in three critic rounds.
- Handoff notes: PR #18, branch head `61efd64` (main merged in; the WIP commit was
  folded into `b7c4958`). The branch also edits `docs/spatial-audio-design.md`, which
  this roadmap touched (one line); whichever merges second resolves that line.

## Node acoustics-sweep: measured listener sweep with FFT notch check

- Objective: prove end to end that propagation plus mixing produces the comb-filter
  notches geometry predicts while a listener moves through a room, without clicks.
- Edge notes: consumes from `acoustics-cathedral` the 64-tap publisher, exact tap
  timing and the FFT helpers in `crates/engine-audio/tests/acoustic_util` (copy the
  needed helpers into the new test; do not depend on another crate's test module).
  `std-audio-acoustics` waits for this node because it owns `crates/engine-acoustics/`.
- Design (decided here; numbers assume 48 kHz and 512-frame mix blocks):
  - Test file `crates/engine-acoustics/tests/sweep.rs` (engine-acoustics already
    depends on engine-audio). CPU backend, fixed RNG seed, `reflection_order` 1,
    diffraction off, air absorption off, reverb renderer off, `StereoPan` voice.
  - Room: one rigid floor plane (absorption 0 in all bands) under a static source at
    1.5 m height; listener at 1.5 m height. The image source is 3 m below the source.
  - Notch part. Probe: a looped clip of exactly 4096 samples of periodic noise built
    in the frequency domain (unit magnitude per bin, seeded random phase), so every
    4096-sample window of the steady-state output is a circular convolution and
    `H(k) = Y(k) / X(k)` per bin is exact (bin width 11.7 Hz, no window). Positions:
    16 horizontal distances evenly from 2 m to 8 m. At each position publish the
    service's result, mix 4 blocks to settle (2048 frames: the tap glide and parameter
    ramp take 1024 frames and the direct propagation delay line slews about 1120 frames
    for a 0.4 m step at `TAP_SLEW` 0.05), then mix 8 blocks (4096 frames, one probe
    period) and take `H` from them. If a step's tap-delay change exceeds
    `TAP_MATCH_S` (0.5 ms) and the tap is re-matched as a new path, use more positions
    (smaller steps) rather than a longer settle.
  - Prediction per position: `dt` = published `ReflectionTap.delay_s` (already
    relative to the direct path) (also
    checked against `(|S' - L| - |S - L|) / 343` within 0.1 ms); notches at
    `(2k + 1) / (2 dt)`. Expected depth from the published 1 kHz band gains:
    `r = tap_gain / direct_gain`, `depth = 20 log10((1 + r) / (1 - r))`. At 2 m this is
    about 11 dB with 1/r spreading, falling with distance; the test uses the derived
    value, so it does not depend on the engine's distance law.
  - Click part. Probe: a looped 250 Hz sine. Render A: the listener glides continuously
    from 2 m to 8 m over 64 blocks (one update per block). Render B: the listener
    stays at 2 m for 64 blocks. Click metric: the maximum absolute second difference of
    the output samples.
- Acceptance checks: `cargo test -p engine-acoustics --test sweep --locked` asserts:
  at every position, each predicted notch below 4 kHz with k <= 2 has a minimum of
  `|H|` within 2 bins, at least `depth - 3 dB` below the mean of `|H|` at the
  neighbouring peaks `k / dt` and `(k + 1) / dt`; the k = 0 notch frequency rises
  monotonically with distance; render A's click metric is at most 2x render B's.
  `cargo clippy -p engine-acoustics --all-targets --locked -- -D warnings`. The
  measured notch table (position, dt, predicted and measured notch frequencies,
  expected and measured depth) goes into [acoustics](../acoustics.md).
- Handoff notes: if the floor gains a band-dependent reflection loss, the derived
  depth already absorbs it; do not widen the bin tolerance. If the published gains
  carry pan or HRTF terms, take `r` from the left-channel gains.
- Outcome: merged as `7849027` (PR #21); the measured notch table is in
  [acoustics](../acoustics.md).

## Node platform-closeout: platform and Steam documentation close-out (P10)

- Objective: finish the platform plan's last stage: README and platform docs state
  CI-verified Linux/macOS support with exact limits; per-OS build prerequisites;
  Steam doc reflects the finished S11.
- Edge notes: consumes CI and release evidence from `packaging-release` (run
  42462203751) and `steam-packaging` (main CI 42558066575, release 42558335188).
- Work: README "Prerequisites" (line 78) replaces "Linux and macOS builds and
  interactive execution remain unverified" with CI-verified build and test, naming the
  run and keeping interactive hardware execution as unverified; `docs/building.md`
  gains per-OS prerequisites (Linux packages as installed in `ci.yml`; macOS Xcode
  command-line tools); `docs/steam.md` intro drops "the Windows parts of S11" wording
  and its Roadmap section records the release run's Steam depot rows (read with
  `gh run view 42558335188 --json jobs`), leaving only signing (`macos-signing`) and
  manual SteamPipe upload.
- Acceptance checks: goal 2 grep; `gh run view 42558335188 --json jobs` shows the
  Steam rows the doc cites as green; every command added to `docs/building.md` was run
  on its OS (CI or locally) and noted in the outcome.
- Handoff notes: the replaced plan required its evidence (goal 1/3 run ids, live Steam
  results, P3 root cause) to be preserved before deletion; run ids and the P3 root
  cause are now in the done nodes above, and live Steam results are in
  [Steam](../steam.md#live-tests). The P3 `physics_destruction.rs` comment fix moved
  to `std-project-split-sim-lints`, which owns that file.
- Outcome: merged as `442b920` (PR #17); goal 2 holds on `main`.

## Node std-foundations-leaves: standards procedure for the four leaf crates

- Objective: bring `engine-ecs` (161 lines), `engine-log` (395), `engine-platform` (206)
  and `engine-editor-settings` (494) to the standard with the
  [standards procedure](#standards-procedure). Estimated 300-800 changed lines, mostly
  docs, `# Errors`/`# Panics`, `#[must_use]`, `#[non_exhaustive]` and the lint block; no
  file splits needed.
- Checklist:
  - [ ] one commit per crate: ecs, log, platform, editor-settings (branch so far +294/-6,
    4 commits);
  - [ ] `engine-log` `InitError` `#[non_exhaustive]` (and `thiserror` if it moves;
    `engine-tooling` only Displays it);
  - [ ] `HostPlatform`/`Capability` `#[non_exhaustive]` (`engine-tooling` `steam.rs`
    already has a `_` arm); never put `#[non_exhaustive]` on `PackageHost`
    (`engine-tooling` builds it with struct literals);
  - [ ] `#[must_use]` on `Buffered::new`;
  - [ ] crate-root deny marker in each of the four `src/lib.rs`.
- Aliases: `std-foundations`
- Edge notes: `std-errors-core` supplies `engine_core::Error` and the
  `check-typed-result.sh` and `check-anyhow-reexport.sh` scripts that steps 1 and 6 run.
  No edge to `std-foundations-graph` or `std-foundations-core`: no shared paths, and the
  audit (`_plan.json`) found every change additive for the other packages.
- Acceptance checks: procedure steps 1-6 pass for `engine-ecs`, `engine-log`,
  `engine-platform`, `engine-editor-settings`; `cargo test -p <crate> --locked` for each;
  `bash scripts/ci/check-typed-result.sh` passes with the four markers in place;
  `cargo clippy --workspace --all-targets --locked -- -D warnings` passes (downstream
  crates still compile); PR CI green.
- Outcome: merged as `265ff72` (PR #25, +294/-6 in 8 files): `engine-ecs`, `engine-log`,
  `engine-platform` and `engine-editor-settings` meet procedure steps 1-6 with the
  crate-root deny markers in place.
- Handoff notes: preferred to merge first of the three packages. Record the
  `double_must_use` and typed-result-gate lessons for `std-foundations-core`'s procedure
  section.

## Node std-foundations-graph: standards procedure for the graph crates

- Objective: bring `engine-graph` (1,926 lines), `engine-material-graph` (456) and
  `engine-editor-graph` (1,104) to the standard with the
  [standards procedure](#standards-procedure). Estimated about 1,200-1,600 changed
  lines, most of it file and function splits; at the top of the PR size rule, accepted
  because the user settled the three-package shape.
- Checklist:
  - [ ] `engine-graph`: docs (185 gaps), types (11), the `edit.rs` mutate split
    (dispatcher plus `mutate_node`/`mutate_edge`/`mutate_document`);
  - [ ] `engine-material-graph`: `compile_checked` split, docs;
  - [ ] `engine-editor-graph`: docs (36 gaps), canvas split (`show`/`inspector`/`canvas`);
  - [ ] `PortType` `#[non_exhaustive]` plus the one `_ => None` arm in
    `crates/engine-ai/src/blackboard.rs` `BbValue::from_json`, in the same PR;
  - [ ] keep the `NodeTypeRegistry::register` (`Result<(), String>`) and
    `GraphDocument::to_json_pretty` signatures unchanged; document `# Panics` instead, so
    domain kind modules and `engine-mcp` do not ripple;
  - [ ] run `check-typed-result.sh` early: marking `engine-editor-graph` compiles
    `engine-project`'s tree under the typed alias.
- Aliases: `std-foundations`
- Edge notes: `std-errors-core` supplies the error type and CI scripts. It writes
  `crates/engine-ai/src/blackboard.rs`, which `std-sim-ai` owns afterwards (that node
  depends on this one), and changes the `engine-graph` API consumed by `engine-ai`,
  `engine-gameplay`, `engine-animation`, `engine-script`, `engine-editor` and
  `engine-mcp` (their std nodes depend on this one).
- Acceptance checks: procedure steps 1-6 pass for `engine-graph`,
  `engine-material-graph`, `engine-editor-graph`; `cargo test -p <crate> --locked` for
  each; `cargo test -p engine-ai --locked`; `bash scripts/ci/check-typed-result.sh`
  passes; `cargo clippy --workspace --all-targets --locked -- -D warnings`; PR CI green.
- Outcome: merged as `d873830` (PR #26, +1,193/-528 in 15 files): `engine-graph`,
  `engine-material-graph` and `engine-editor-graph` meet procedure steps 1-6, including
  the `edit.rs`, `compile_checked` and canvas splits.
- Handoff notes: if the work grows past about 1,500 lines, split `engine-material-graph`
  and `engine-editor-graph` into a follow-on node with a hard edge on this one (they
  consume the migrated `engine-graph`); not needed at the current estimate.

## Node std-foundations-core: engine-core and facade standards, procedure section

- Objective: steps 2-6 of the [standards procedure](#standards-procedure) for
  `engine-core` (1,086 lines) and the `engine` facade (151); step 1 stays exempt until
  `std-errors-contract`. Write the per-crate procedure as a section of
  `docs/coding-standards.md`. Estimated 550-900 changed lines.
- Checklist:
  - [ ] `engine-core` steps 2-6 (commit `aa65561`, +240/-44 so far): docs (61 gaps),
    `EngineApp` doctests, panics, `#[must_use]` (`error.rs` attributes only),
    `#[non_exhaustive]` `Stage`/`AppState` (approved v0.2.0 change), deny marker;
  - [ ] `engine` facade: `src/lib.rs` deny marker and doctest;
  - [ ] run `bash scripts/ci/check-typed-result.sh` with the `engine` marker in place
    before landing: marking `engine` pulls its whole default-feature tree
    (`engine-desktop`, `engine-project`, about 35 crates) under the typed alias;
  - [ ] procedure section in `docs/coding-standards.md` (copied from this plan's
    [standards procedure](#standards-procedure)), with the lessons from leaves and graph
    (`double_must_use`, typed-result gate) if they have merged; otherwise record them in
    this node's handoff.
- Aliases: `std-foundations`
- Edge notes: `std-errors-core` supplies the error design and the expand bridge this
  node must not remove. Every later `std-*` node depends on this node because it owns the
  procedure document; `render-pipelining-core-split` and `std-errors-contract` depend on
  it because they write `crates/engine-core/`. Soft merge-order preference (not an
  edge): land after leaves and graph so the procedure records their lessons.
  `thread-affinity` also edits `docs/coding-standards.md`, but only the audited unsafe
  FFI crate list; this node adds the separate procedure section. The sections are
  disjoint, so there is no edge: whichever of the two merges second rebases over the
  other.
- Acceptance checks: the procedure is a section of `docs/coding-standards.md` (only this
  node edits that section); procedure steps 2-6 pass for `engine-core` and `engine`;
  `cargo test -p engine-core -p engine --locked`; `cargo test --doc -p engine-core
  --locked` runs the `EngineApp` doctests; `bash scripts/ci/check-typed-result.sh`
  passes; `cargo clippy --workspace --all-targets --locked -- -D warnings`; PR CI green.
- Outcome: merged as `b54af1e` (PR #27, +359/-48 in 8 files): `engine-core` and the
  `engine` facade meet procedure steps 2-6 and the per-crate procedure is a section of
  `docs/coding-standards.md`.
- Handoff notes: every later `std-*` PR node records per-crate status in its own Outcome,
  not in the standards doc.

## Node thread-affinity: CPU core binding for the engine's thread pools

- Objective: the ECS compute pool and the async-compute and IO pools can be bound to
  chosen physical cores, as a project setting and a player-facing runtime setting
  (applied at start-up; a change needs a restart). Modes:
  - `auto` (default, user decision 2026-12-20): resolved from the detected
    architecture at start-up. As planned: uniform CPU: compute workers = physical cores
    - 1, no pinning. Hybrid P/E: compute workers = P physical cores - 1, restricted as a
    set to the P cores; IO and async-compute restricted to the E cores (to the P set when
    there are fewer than 2 E cores). Unequal L3 domains (AMD X3D): the larger-cache
    domain plays the P role. Equal multiple L3 domains: compute stays in one domain
    when it has at least 6 physical cores (else the whole machine, IO and async
    unpinned). Every pool has at least 1 thread; a P set (or larger-cache domain)
    under 4 physical cores counts as uniform; on hybrids IO = max(1, E/2) and
    async-compute = max(1, E - IO); elsewhere IO and async keep bevy's sizing. The
    start-up (main) thread joins the compute set on Windows only (CPU Sets are not
    inherited; on Linux `sched_setaffinity` would leak into later dedicated threads).
    Any detection error, or unknown L3 sizes, falls back to the uniform rule on
    `available_parallelism`; L3 sizes equal within 10% mean equal domains (the
    equal-L3 rule above), not an X3D part. macOS takes P/E counts from sysctl
    `hw.perflevel0/1.physicalcpu` and applies QoS classes only. The resolved plan and
    any fallback are logged. The branch has since changed `auto` (see handoff notes);
  - `all`: every logical core, no pinning (the behaviour before this node);
  - `count(n)`: n worker threads, each pinned to a distinct logical core picked at
    random from the allowed set (seed logged);
  - `performance`: only performance cores (set restriction);
  - `efficiency`: only efficiency cores (set restriction);
  - `physical`: one thread per physical core, pinned to one logical sibling
    (simultaneous multithreading siblings left free).
  Design: a new crate `engine-cpu` detects the topology (logical to physical core map,
  core class P/E, L3 cache domains and their sizes, processor groups beyond 64 logical
  cores on Windows) and restricts or pins the current thread. Set restriction uses
  Windows CPU Sets (group affinity as fallback) and the Linux affinity mask;
  one-thread-one-core pinning is only for `count(n)` and `physical`. `engine-cpu` is an
  audited FFI crate under the coding-standards unsafe procedure (Windows
  `GetLogicalProcessorInformationEx` efficiency class and `SetThreadGroupAffinity`;
  Linux sysfs `cpu_core`/`cpu_atom` or `cpufreq` capacity and `sched_setaffinity`;
  macOS sysctl `hw.perflevel*`; the Intel-mac build without `gdt-cpus`). The pools are
  built before the first tick with `bevy_tasks` `TaskPoolBuilder::on_thread_spawn`, in
  the engine-project runtime construction before `app.startup()`, the one choke point
  for the desktop runner, the headless and packaged `runtime_entry.rs` path, editor play
  and MCP; `engine-core` is not touched. `bevy_tasks` is pinned to the exact version
  `bevy_ecs` uses (a second version would make pinning a silent no-op). The allowed set
  is the process affinity mask (Windows process and group affinity; Linux
  `sched_getaffinity`, which reflects cgroup cpusets), so containers work. The pools
  are process-global `OnceLock`s that bevy initialises lazily on the first parallel
  schedule run: after `get_or_init` the runtime compares `thread_num()` and the stored
  mode with the request and logs a warning on a mismatch (never panics). The setting
  is per process: a second project opened in the same editor process inherits the
  first pool. Fallbacks are explicit and logged: a CPU with one core class makes
  `performance` equal `all` and `efficiency` fall back to `all`; macOS has no hard
  affinity, so pinning is skipped with a warning and only the thread count and
  quality-of-service class apply; `count(n)` above the allowed set clamps.
- Checklist:
  - [x] topology model and OS detection (Windows, Linux, macOS, Intel mac);
  - [x] modes, pure resolver, pool builder, mismatch registry;
  - [x] runtime hook, project and player `threads` setting, `docs/threading.md`;
  - [x] adaptive `auto` controller with worker parking on hybrid CPUs (commits
    `c9fd538`, `387ce7b`, `2d5a1d6`, `7e83cda`, `96ada0d`);
  - [ ] frame-time benchmark run and table recorded (pending);
  - [ ] node text, PR #20 description and `docs/threading.md` reconciled with the
    branch's `auto` semantics, and the user's confirmation recorded;
  - [ ] rebase over `main`, dropping `3b62dc9` (hotfix #22 merged as `9297540`).
- Aliases: none
- Edge notes: `pending-gate` supplies the runtime and settings it hooks into. Recorded
  exception to refactors-first: the user asked for this directly on 2026-12-20; it
  writes no file a running node owns (`engine-core` is untouched). `std-project-split-seams-paths`,
  `std-desktop-errors`, `std-tooling`, `simd-baseline` and `render-pipelining-thread`
  depend on it because they write `crates/engine-project/`, the desktop runner entry,
  `crates/engine-cpu/` or the render-thread placement. It edits only the audited unsafe
  FFI crate list in `docs/coding-standards.md`, while `std-foundations-core` adds the
  separate procedure section to the same file: disjoint sections, no edge, and whichever
  merges second rebases over the other.
- Acceptance checks: `cargo test -p engine-cpu` covers mode resolution on recorded
  topologies (hybrid 8P+16E with SMT on P only, homogeneous SMT, no SMT, more than 64
  logical cores, single core, 2 cores without SMT, 1P+4E, AMD dual-CCD X3D 8+8 with
  SMT, ordinary dual-CCD 8+8 (expected: compute in one domain), 2x4-core equal L3
  (expected: whole machine), a VM without L3 data, Apple 4P+4E) through a pure function
  from (mode, topology, allowed set) to a pool plan (thread count and per-thread core
  list), never the global pools; an ignored host test in its own test binary builds the
  global pools, pins a thread per mode and reads the restriction back (Windows:
  `GetThreadSelectedCpuSets` for set modes, affinity for pinned modes; Linux: the
  affinity mask), and asserts that a thread spawned after set-up keeps the process mask;
  a test in its own test binary covers the already-initialised mismatch warning;
  `cargo tree -i bevy_tasks --workspace --locked` lists one version; the crate builds on
  all CI platforms including `x86_64-apple-darwin`; adaptive rule and controller unit
  tests pass (`cargo test -p engine-cpu adaptive`) and park tasks are admitted only in a
  `frame_tick` window; a frame-time benchmark (own binary, a fresh process per mode; a
  parallel ECS workload of 100k entities and 4 parallel systems, 200 warm-up then 2000
  measured frames) records the mean and 1%-low table per mode in `docs/threading.md` and
  in this node's Outcome; `docs/threading.md` documents modes, `auto` per architecture,
  fallbacks, the per-process scope and the restart rule; `engine-core` is untouched
  (`git diff --stat origin/main -- crates/engine-core` is empty); workspace clippy
  `-D warnings`, fmt-check and `cargo deny --locked check` pass.
- Outcome: merged as `99c3be9` (PR #20, +5,965/-4 in 41 files): the new `engine-cpu` crate
  sizes and pins the engine's thread pools, with `auto` as the default mode adapting at
  runtime on hybrid CPUs.
- Handoff notes: size exception recorded: PR #20 is about four times the PR size rule.
  It stays one node because carving an open PR into stacked PRs needs branch surgery;
  the alternative split (detect, plan, runtime, adaptive as four stacked PRs along the
  module boundaries) is root's call. Open question: the planned `auto` above differs
  from the branch, where commit `3f77223` makes hybrid and uniform `auto` start
  unrestricted and commit `96ada0d` makes uniform `auto` equal `all` with an adaptive
  controller on hybrids; because `auto` as default was a user decision, the user should
  confirm the change, and PR #20's description (which says the default is `all`) needs
  updating. Dedicated threads (audio, decode workers, acoustics service, ML runtime) keep
  their own threads; `engine-cpu` exposes `pin_current_thread` so a later node can bind
  them. The benchmark numbers inform later tuning of the `auto` rules.

## Node std-render-pipeline-errors: render-pipeline error enum (step 1)

- Objective: procedure step 1 for `engine-render-pipeline` (22.7k lines, 50 files, 80
  `anyhow` lines): a `thiserror` enum in `src/error.rs`, `anyhow` dropped from
  `[dependencies]`. It touches most files, so the size and lint PRs follow it.
- Checklist:
  - [ ] `src/error.rs` with the crate's error enum;
  - [ ] replace every `anyhow` call site in `src/`;
  - [ ] drop `anyhow` from `Cargo.toml` `[dependencies]`.
- Aliases: `std-render`
- Edge notes: `std-foundations-core` supplies the procedure. The render crates use their
  own `anyhow`, not `engine_core::Result`, so no edges to other render nodes.
- Acceptance checks: step 1 checks for `engine-render-pipeline`
  (`cargo tree -e normal -i anyhow -p engine-render-pipeline --depth 1 --locked` does not
  list it, `rg -n anyhow crates/engine-render-pipeline/src` prints nothing,
  `bash scripts/ci/check-anyhow-reexport.sh crates/engine-render-pipeline` passes);
  `cargo test -p engine-render-pipeline --locked`; GPU suite
  `cargo test -p engine-render-pipeline --locked -- --include-ignored --test-threads=1`
  on the RTX 5080 recorded.
- Outcome: merged as `977fa17` (PR #29, +748/-413 in 93 files): `engine-render-pipeline`
  returns its own `thiserror` `Error` from `src/error.rs` and no longer depends on
  `anyhow`.
- Handoff notes: none.

## Node std-project-split-decision: engine-project decomposition decision

- Objective: decide how to decompose `engine-project` (224 files, about 84k lines, 45
  `pub mod`, 31 engine dependencies, 25 oversize files) before any per-file splitting:
  A) split into crates along existing module groups (schema/document, runtime, ui_tree,
  simulation/physics, world services, gameplay, networking, render extraction) with
  `engine-project` kept as a re-exporting facade so downstream paths stay compatible;
  B) one crate with `pub(crate)` modules and enforced module boundaries; C) hybrid.
  Criteria: compile time, public surface, downstream breakage (facade, MCP, tooling,
  desktop), test layout. Docs-only PR, about 300 lines.
- Checklist:
  - [ ] measure compile time and the downstream import surface for each option;
  - [ ] decision record in `docs/decisions/` with the rejected options;
  - [ ] crate layout section in `docs/architecture.md`;
  - [ ] the area split of `std-project-split` into PR nodes (IDs, paths, edges), handed
    to root to replace the placeholder node.
- Aliases: none (the old ID `std-project-split` is now the group of the area nodes).
- Edge notes: `std-errors-core` supplies the error decision (each new crate boundary
  gets its own error enum). `thread-affinity` (PR #20) adds the `engine-cpu` row to the
  Layers table of `docs/architecture.md`, the same table this node's crate layout
  rewrites, and adds `crates/engine-project/src/threading.rs`, which the decision must
  place; so this node starts after it merges. `render-pipelining-core-split` edits only
  the `### Lifecycle` subsection of that doc (disjoint, no edge).
- Acceptance checks: the decision record exists with the rejected options
  (`ls docs/decisions/*project-split*`); the plan proposal lists every area node with
  paths and estimated size under about 1,500 lines; PR CI green (docs only).
- Outcome: merged as `790480f` (PR #30, +644/-1 in 3 files): [the decision
  record](../decisions/engine-project-split.md) chooses option C (seams, extraction behind
  re-exports, per-crate standards) and its appendix became the 38 `std-project-split-*`
  area nodes.
- Handoff notes: `acoustics-cathedral` and `thread-affinity` write
  `crates/engine-project/`; the code split (not this decision) waits for them.

## Node expansion-baseline: programmable 2D/3D engine baseline

- Objective: the original expansion from the 2D engine: hierarchy and TRS, prefabs,
  shared MCP/editor document commands, custom native components, bounded events and
  callbacks, 2D/3D render paths with custom WGSL, physics, animation, assets, UI,
  grid navigation, loopback replication, profiling, remappable input with
  accessibility adapters (replaced plan `engine-expansion-plan.md`, criteria 1-9).
- Outcome: validated at `887848b` on 2026-10-24: 3,327 workspace tests and 102 example
  tests passed; fmt and Clippy clean. Record:
  [engine expansion validation](../engine-expansion-validation.md).
- Handoff notes: the validation record's "Remaining boundaries" list is dated; IBL,
  cascades, crowd avoidance, prediction/rollback, NAT traversal and matchmaking were
  delivered later (nodes `parity-wave`, `render-round2`).

## Node advanced-engine: PBR, NavMesh, secure multiplayer, acoustics, DLSS SR/FG

- Objective: replaced plan `advanced-engine-plan.md`: metallic-roughness PBR with
  shadows, layered NavMesh, mutual-certificate TLS 1.3 multiplayer, spatial audio with
  CPU/GPU acoustics, optional DLSS through official NGX interfaces; Windows, Linux and
  macOS hosts only.
- Outcome: PBR `c643098`; NavMesh `a9d1d8a`; TLS transport `7a65727`; dependency
  resolution `d397788`; DLSS SR `48884c7`, FG `15edeb2`/`48197db`; acoustics merged as
  `4e818ef`. All ancestors of `origin/main`.
- Handoff notes: discrepancy: the replaced plan's status table (dated 2026-10-24) says
  DLSS Frame Generation is not implemented; the code (`crates/engine-dlss/src/framegen/`)
  and [DLSS](../dlss.md) show native FG with desktop integration. Ray Reconstruction
  remains open (unrefined item `dlss-ray-reconstruction` in group `dlss-completion`). Its "known remaining boundaries" (crowd
  avoidance, prediction/rollback, matchmaking, NAT traversal) are done in
  `parity-wave`.

## Node parity-wave: networking, physics, ray tracing and AI parity streams

- Objective: the 2026-10-25/26 parity streams that no replaced plan tracked as stages:
  QUIC, replication, prediction/rollback, NAT traversal and relay, online services and
  matchmaking, voice transport, XPBD cloth/soft bodies, destruction, fluids, vehicles,
  ray-tracing core, ORCA crowds.
- Outcome: crates `engine-net-quic` (`8c218cb`), `engine-net-predict` (`3ee5fdf`),
  `engine-net-nat` (`7d2b117`), `engine-online` (`1b100ce`), `engine-xpbd` (`dbb4394`),
  `engine-render-rt` (`99a589f`), crowds `ac4a449`; networking merged into the line
  that became `main` at `91b961c`. All ancestors of `origin/main`.
- Handoff notes: recorded for completeness so later nodes can name it as a dependency.

## Node world-suite: tilemaps, PCG, streaming, terrain, foliage, water, large worlds

- Objective: replaced plan `pending-features-plan.md` stage 1 (external owner).
- Outcome: handoff `255035b` (batch B `38d687f`) integrated into `598e395`: 5,015
  passed, 0 failed, 153 ignored; 11 World GPU tests on Vulkan passed.

## Node ai-gameplay-scripting: AI gameplay and scripting

- Objective: stage 2: crowds, BT/ST graphs, perception, EQS, smart objects, abilities,
  inventory, quests, dialogue; script core V0-V4, visual scripting and the Rhai text
  backend with an independent security review.
- Outcome: gameplay `d88464d`, integrated `6f515bd`; visual runtime `a4968ff`; Rhai
  `cdce954` with adversarial suite `535814a`; recorded `d10b6a9`. Residual risks (no
  global script heap cap; worker panic propagates; native stack overflow aborts) are in
  [scripting](../scripting.md).

## Node audio-anim-editor: audio streaming, animation, editor, integrations

- Objective: stages 3, 4, 5 and 8: streamed PCM and media clock, compressed decoding,
  procedural audio, voice capture/Opus, physics audio; pose graphs, blend spaces, IK,
  retargeting, morphs, sequencer; scene editor, graph canvas, hot reload.
- Outcome: integration commits `d6823dc`, `b41c636`, `164b9ed`, `b62ef9e`, `8d9b88b`,
  `f52cf2f`, `2ff6f10` and the assembly series ending `7fc0c85`; accepted by the
  `pending-gate` run.

## Node platform-services: XR, ML, services, video

- Objective: stage 7: OpenXR, ONNX CPU inference, the existing self-hosted server and
  FFmpeg video with the shared audio/caption clock.
- Outcome: services `ebc765c`, XR `8e6701f`, ML `6183242`, video `2bdf9bb`.
- Handoff notes: video frames reach 3D material texture streams only; sprite
  texture-stream integration was left outstanding (node `video-sprite-streams`).
  GPU ML inference is explicitly unavailable ([ML](../ml.md)).

## Node render-round2: rendering round two and integration seams

- Objective: stages 6 and 9: shared shadows with terrain/foliage casters, ordered UI
  overlays, `OpaqueEffects` seam, IBL/probes, supplied lightmaps, SSR, DOF/motion blur,
  spatial AA, native temporal upscaler, atmosphere, fog, clouds, decals, GPU particles,
  Hi-Z with authored LODs, HDR output, material graph, 2D lighting.
- Outcome: shared shadows `f56981d`, World casters `6fb2d85`, IBL `2c1c665`, Hi-Z
  consumer `408328a`, lightmaps `6b6336c`, R9 merges `d5dcb8b`..`ac55656`, clouds
  `c0ab566`; GPU results recorded by the `pending-gate` run.
- Handoff notes: no performance numbers exist for Hi-Z or any R9 effect (node
  group `std-perf`); lightmaps consume supplied data only (unrefined item
  `render-lightmap-baker`).

## Node pending-gate: combined pending-features gate

- Objective: stage 10: one combined revision passing fmt, strict Clippy, the workspace
  suite, examples and all GPU suites.
- Outcome: `main` `c0ab566` on 2026-11-02: 5,880 passed, 0 failed, 358 ignored; all 45
  `gpu_*.rs` files plus `engine-render-rt` and `engine-render-hiz` with
  `--include-ignored --test-threads=1`: 686 passed.
- Handoff notes: hardware-only checks moved to node `hw-verification`. Sharing one
  Cargo target directory between `main` and an integration checkout produced stale
  dependency metadata during this gate; use one target directory per checkout
  ([building](../building.md)). Stale local branches from this phase were deleted on
  2026-12-20 except `codex/ai-scripting` and `claude/parity-platform-services-video`
  (see the housekeeping note under the node table).

## Node engine-facade: facade crate and git-dependency games (F0, F1)

- Objective: the `engine` facade crate and games that depend on the engine through git.
- Outcome: facade merged `d463fe2`; `engine run` and editor play reuse a game's git
  engine dependency `e88e37c`, hardened `5b87004`; template compiled in CI by
  `scripts/ci/check-template.sh`. Tag `v0.1.0` published (`7beaac1`).

## Node ci-all-platforms: CI repair and green Linux/macOS gate (P1-P4)

- Objective: repair CI disk use and make Linux and macOS green with a test-count gate.
- Outcome: P1 disk repair PR #2, run 41442154859, merged `a246c66`; P2 Linux green from
  run 41437886696; P3 macOS green, run 41461667832, merged `a8fe771`; P4 count gate
  PR #5 (`502f662`, `eef4f20`), main run 42397311903 (Windows 6066, Linux 6060, macOS
  6055); flaky-macOS fix PR #4 `68a6ae8`.
- P3 root causes (preserved from the replaced plan): engine-audio `failure_race` was
  decode pacing by a 4-frame queue (fixed with 16384 frames); the procedural parameter
  test was bounded by mix-call count (now a 20 s hang guard); the stalled-writer bound
  measured preemption (now a 250 ms hang guard); debris sleep was chaotic settling
  (test waits for all 10 to sleep); `mcp_exec` counted the macOS `__eh_frame` linker
  warning as a source warning (assertions use `source_warnings()`); BSD sed lacked
  `\b`, so the macOS test count had always been 0.
- Handoff notes: deferred low-impact follow-up: `physics_destruction.rs` runs 550
  ticks where its comment says 7 s (carried into `std-project-split-sim-lints`, which owns the file).

## Node platform-runtime: macOS data root, bundled FFmpeg, bundled game lookup (P5)

- Objective: platform plan P5, one PR.
- Outcome: PR #6, run 42397376437, merged `b365316`.

## Node packaging-release: archives, AppImage, .app, release workflow (P6-P9)

- Objective: platform plan P6-P9: desktop packages and the release workflow.
- Outcome: P6 PR #7 merged `4721062`; P7 PR #8 merged `de25aa5`; P8 PR #10 merged
  `cd9cc42` (universal, ad-hoc signed, `codesign --verify --deep` passes); P9 PR #13
  merged `57bc0a7`, `workflow_dispatch` run 42462203751 green with all artifacts.

## Node steam-core: Steam skeleton, real backend, host, stats, cloud (S1-S5)

- Objective: Steam plan S1-S5.
- Outcome: `3502177`, `c469ded`, `a6a28e8`, `671f286`, `f9d4843`, critic improvements
  `1738deb`, `47ca68a`, `577f025`. Default builds contain no `steamworks` (CI asserts).

## Node steam-net-lobbies: Networking Sockets transport and lobbies (S6-S7)

- Objective: Steam plan S6-S7.
- Outcome: transport `febd5e9`; lobbies `6d8f614` merged `2a09345`; critic round 2
  `c2711b5`.

## Node steam-input-workshop: Steam Input, Workshop, content roots (S8-S10)

- Objective: Steam plan S8-S10.
- Outcome: input `cb19b53`, Workshop `795afda`, content roots design `5698f99` and
  implementation `e3d8e83`, critic fixes `c9deabf`.
- Handoff notes: the live subscribe-install-load check on App 480 needs a prepared
  item and changes the account; moved to `hw-verification`.

## Node steam-packaging: facade feature, depot format, Steam CI rows (S11)

- Objective: Steam plan S11: the facade `steam` feature, depot format and Steam CI rows.
- Outcome: Windows parts merged `a6982c6`; remainder PR #14 merged `6990336`; main CI
  42558066575 green and `workflow_dispatch` release 42558335188 green with all three
  Steam depot rows.

## Node runtime-perf: runtime query and extraction performance

- Objective: unplanned performance work requested for Recursio: runtime walks only
  entities with engine components; meshes extracted once per handle, culled before
  copying, per-entity records retained.
- Outcome: `3a768de`, PR #11 `8224014`, PR #12 `9bea764`.

## Node plan-node-per-pr: roadmap as one node per PR (doctrine 0.12)

- Objective: migrate this roadmap to the node-per-PR format: PR column, groups, aliases,
  and the checker rules in `docs/plans/check_roadmap.py`.
- Outcome: merged as `5a741e5` (PR #23): the node table, bodies and checker that every
  later plan sync is held to.
- Handoff notes: none.

## Node plan-roadmap-sync-1: roadmap status sync and std-project-split refinement

- Objective: sync statuses and PR cells to what merged, and refine `std-project-split`
  into area nodes.
- Outcome: merged as `9c28695` (PR #34): statuses and PR cells match the merged PRs, and
  `std-project-split` is refined into phase nodes.
- Handoff notes: none.

## Node deps-rustix-advisory: rustix 1.1.6 soundness advisory

- Objective: bump `rustix` 1.1.5 to 1.1.6, because cargo-deny rejected the lockfile on
  every branch for a soundness advisory on zero-length xattr buffers.
- Outcome: merged as `9297540` (PR #22): a lockfile-only patch bump of `rustix` to
  1.1.6; no other crate version moved.
- Handoff notes: none.

## Node test-tooling-etxtbsy: retry ETXTBSY in native compiler tests

- Objective: stop the Linux CI flake where a freshly built executable fails with
  `ETXTBSY` because another test thread's fork briefly holds its write handle.
- Outcome: merged as `92ad295` (PR #24): the native compiler test retries `ETXTBSY` when
  it runs a freshly built executable.
- Handoff notes: none.

## Node test-replication-queue-flake: wait for accept in replication queue test

- Objective: stop the macOS CI flake in the replication queue-limit test, where one
  `poll` does not guarantee the client connection is accepted.
- Outcome: merged as `63102be` (PR #28): the queue-limit test waits for the accept
  before it asserts the queue.
- Handoff notes: none.

## Node ci-timing-flakes: harden timing-sensitive tests against runner jitter

- Objective: stop three tests flaking on shared runners, which assert wall-clock bounds
  or race a fixed sleep.
- Outcome: merged as `2309771` (PR #50): each test waits on a condition it controls or
  keeps a justified bound, and the PR fixed a real EPERM bug in engine-tooling
  `terminate_tree`.
- Handoff notes: none.

## Node test-ragdoll-limit-measure: measure ragdoll limits like rapier, over several poses

- Objective: make the limp-ragdoll test measure joint-limit excess with rapier's
  convention and stop asserting one chaotic landing sample, so `simd-baseline` is not
  blocked by it.
- Outcome: merged as `b9050ca` (PR #51): the test measures per-axis quaternion limits
  over several starting poses; the underlying spine twist violation is left to
  `sim-ragdoll-joint-limits`.
- Handoff notes: none.

