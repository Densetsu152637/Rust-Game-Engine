# Engine roadmap

Plan of record: the data in [`engine-roadmap/`](engine-roadmap/) (`plan.json` plus one
`nodes/<id>.json` per node), kept with Doctrine's plan tool since 2026-12-22. Status,
edges, owned paths, PRs and acceptance checks live only there. Read it as Markdown in
[engine-roadmap/plan.md](engine-roadmap/plan.md), which is generated; never edit it by
hand. This file holds what is not per-node data: goals, scope, assumptions, the
standards procedure and group notes.

Commands (`<doctrine>` is a Doctrine checkout or plugin folder, 0.17 or newer):

```bash
node <doctrine>/scripts/plan.mjs ready --plan docs/plans/engine-roadmap
node <doctrine>/scripts/plan.mjs set <ID> status done --pr Densetsu152637/Rust-Game-Engine#N --plan docs/plans/engine-roadmap
node <doctrine>/scripts/plan.mjs check --plan docs/plans/engine-roadmap
node <doctrine>/scripts/plan.mjs render --plan docs/plans/engine-roadmap --out docs/plans/engine-roadmap
```

Plan owner: Claude root (single writer). The Markdown roadmap with its node table and
bodies, and its checker `check_roadmap.py`, are in Git history at `f7436a1`. The plans
it replaced (`docs/pending-features-plan.md`, `docs/platform-and-steam-plan.md`,
`docs/advanced-engine-plan.md`, `docs/engine-expansion-plan.md`) are at `bf2a9da`.

## Goals

Each goal is true or false; the named check decides it.

1. **Roadmap integrity.** The plan data is valid: known statuses, no unknown dependency,
   no cycle, every retired ID resolves. Check:
   `node <doctrine>/scripts/plan.mjs check --plan docs/plans/engine-roadmap` reports
   0 errors, and rendering again leaves `plan.md` unchanged.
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
  (PR numbers where they exist) with merge SHAs as evidence; see group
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
  (`[workspace.dependencies]` entry, `[workspace] members`, `[profile.release]`), as each
  node's paths state.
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
`examples/`, `docs/`.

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

## Group notes

Membership and status come from the plan data (`list --group <group>`). A group has no
PR and no edges and is done when all its nodes are done. Group names reuse the old
coarse node IDs.

- `std-foundations`: Old node `std-foundations` (standards batch 3f) in the three user-settled packages. Preferred merge order leaves, graph, core (not an edge: changes are additive across packages per the audit). Integration gate before root marks the group done: with all three markers on `main`, `bash scripts/ci/check-typed-result.sh` lists all 9 crates, and `cargo test --workspace --locked` and `cargo clippy --workspace --all-targets --locked -- -D warnings` pass. All three merged: PRs #25, #26 and #27.
- `std-render`: Old node `std-render` (batch 3a). Render-pipeline chain: errors -> {frame -> frame-moves, passes, passes-lighting -> shaders} -> lints; the other crates run in parallel. Outside dependents that need "the render pipeline refactored" point at `std-render-pipeline-lints`.
- `std-desktop-tooling`: Old node `std-desktop-tooling` (batch 3b). The final desktop node is `std-desktop-lints`.
- `std-simulation`: Old node `std-simulation` (batch 3c); all 17 crates covered; parallel except each `-size` node before its crate's lints node.
- `std-audio`: Old node `std-audio` (batch 3d).
- `std-network-platform`: Old node `std-network-platform` (batch 3e); all 14 crates covered.
- `std-project-split`: Old placeholder node `std-project-split` (audit batch 2, F2c), refined 2026-12-21 from the appendix of [the decision record](../decisions/engine-project-split.md): phase 1 seams (seams-paths -> seams-kernel -> seams-docs-world -> seams-docs-ui), phase 2 extraction chain (core -> ui -> net -> sim -> world -> logic, serial; the phase-2 gate runs in net), phase 3 per-crate size and lints nodes. About 41,500 counted lines in 38 nodes. Dependents that need the whole split point at `std-project-split-project-lints`.
- `std-perf`: Old node `std-perf` (audit batch 4).
- `render-pipelining`: User priority (2026-12-20). Baseline and core-split run in parallel; thread joins them. See [the group intro](#render-pipelining-group-intro).
- `dlss-completion`: Old coarse node `dlss-completion`: a serial chain on `engine-dlss` and the desktop DLSS paths. Ray Reconstruction is the unrefined node `dlss-ray-reconstruction`. Every RTX 5080 result is a local run with the user present.
- `render-effects-followups`: Old coarse node re-planned one effect at a time, as its acceptance text asked; large effects split into two serial PRs. Chains: atmosphere LUTs -> atmosphere integration -> clouds (transmittance LUT, `src/wgsl/lighting.wgsl`); fog froxel -> fog volumes (after atmosphere integration: shared transparent pass `src/builtin/mesh.rs`) -> decals (forward-shading option writes the same `mesh.rs`); particles on their own. Every node carries both old checks: per-effect GPU readback tests in `gpu_*` style, and no performance claim without a `std-perf` benchmark.
- `platform-shipping`: Ship readiness: docs close-out (done) and the x86-64-v3 baseline, which waits for the `train/v0.2.0` release train (node `ci-release-train`).
- `owner-deferred`: Deferred by the owner 2026-12-20: macOS Developer ID signing (no certificate) and the user-present hardware checks. No node depends on them, so they block neither other nodes nor roadmap completion; the group stays open until the owner reinstates them (status back to pending).
- `acoustics`: PRs #18 and #21.
- `plan-maintenance`: Retroactive nodes for the roadmap's own sync PRs (#23 migration, #34 sync, this sync).
- `ci-hygiene`: Retroactive nodes for the CI and test fixes #22, #24, #28, #50 and #51 (not roadmap work, but each merged PR maps to one node), plus the release-train workflow (#52).
- `simulation-correctness`: Product follow-up to the ragdoll test fix (#51): the spine twist limit under load at rest, found by the `simd-baseline` debugger run. Pending.
- `pre-rule-history`: Work done before the node-per-PR rule, kept as done nodes (several merges or PRs each) so edges and handoff references resolve. Bodies are condensed; merge SHAs and PRs are kept.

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
