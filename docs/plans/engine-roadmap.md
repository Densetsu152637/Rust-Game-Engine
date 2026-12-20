# Engine roadmap

Last updated: 2026-12-20 (plan gate converged; standards-batch-0 merged), against `origin/main` `bb113e2` (branch heads checked:
`feat/acoustics-cathedral` `61efd64`, PR #15 merged as `bb113e2`).
Plan owner: Claude root (single writer). This document replaces
`docs/pending-features-plan.md`, `docs/platform-and-steam-plan.md`,
`docs/advanced-engine-plan.md` and `docs/engine-expansion-plan.md`; their full text is in
Git history (last revision `bf2a9da`).

## Goals

Each goal is true or false; the named check decides it.

1. **Roadmap integrity.** The node table is acyclic, every Depends-on ID exists, every
   node has exactly one body, the Mermaid edges equal the table edges and the Mermaid
   `class` lines match the table statuses. Check:
   `python docs/plans/check_roadmap.py docs/plans/engine-roadmap.md` prints `OK` and
   `python docs/plans/check_roadmap.py --self-test docs/plans/engine-roadmap.md` prints `SELF-TEST OK`.
2. **Platform and Steam plan closed.** Node `platform-closeout` is done: no Linux or macOS
   build-or-test claim is marked unverified. Check:
   `grep -n -i "unverified" README.md docs/platforms.md docs/desktop-packaging.md`
   returns only Developer ID signing, notarisation and physical-hardware lines.
3. **Acoustics upgrade merged and measured.** Nodes `acoustics-cathedral` and
   `acoustics-sweep` are done. Check on `main`:
   `cargo test -p engine-audio --test acoustic_comb --locked` and
   `cargo test -p engine-acoustics --test sweep --locked` pass.
4. **Coding standards met.** Every `std-*` node is done. Check:
   `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` passes
   and both of these print nothing:
   `for f in crates/*/src/lib.rs; do rg -U -q 'deny\(\s*missing_docs' "$f" || echo "$f"; done`
   (every library root carries the deny attributes listed in
   [std-foundations](#node-std-foundations-standards-batch-3f-foundations-template)) and
   `cargo tree -e normal -i anyhow --workspace --depth 1 --locked | grep -oE 'engine[a-z-]* v0' | grep -vE '^engine-(desktop|tooling) v0'`
   (no workspace crate other than the tooling binary and the desktop runner depends on
   `anyhow`; external crates such as `tract-core` are ignored by the filter).
5. **Hardware-only checks recorded.** Node `hw-verification` is done: each listed device
   check has a dated pass, fail or not-available row in `docs/hardware-verification.md`
   (first column the ISO date).
   Check: `grep -cE '^\| [0-9]{4}-' docs/hardware-verification.md` (rows that start with
   a date) is at least the number of checks listed in the node.

## Scope and non-goals

- In scope: every open item from the four replaced plans and from the coding-standards
  audit (findings F1-F14), the in-flight acoustics and standards branches, and the
  optional editor launcher. Done work from those plans is kept as coarse done nodes with
  merge SHAs as evidence.
- Not in scope: per-feature limits already documented in feature docs ("Limits",
  "Deferred" sections) that no plan scheduled; those docs stay authoritative for
  behaviour and limits. Add a node here only when a limit gets a concrete next step.
- Non-goals (carried over and still in force): mobile, browser and console hosts;
  Steam game-server API; bundling FFmpeg; automated real Workshop uploads; DLSS on
  macOS; Unity parity or production-scale claims without measurement; real SteamPipe
  uploads from CI (manual with SteamCMD and partner credentials).

## Assumptions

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
  [DLSS](../dlss.md); [rendering architecture](../rendering-architecture.md).
- [Coding standards](../coding-standards.md).

## Nodes

| ID | Status | Depends on | Owner | Paths |
| --- | --- | --- | --- | --- |
| expansion-baseline | done | — | Codex root (historical) | workspace baseline, `examples/` |
| advanced-engine | done | expansion-baseline | Codex/Claude roots (historical) | `crates/engine-render*`, `engine-navigation`, `engine-network`, `engine-acoustics*`, `engine-audio`, `engine-dlss` |
| parity-wave | done | advanced-engine | Claude parity managers (historical) | `crates/engine-net-*`, `engine-online`, `engine-physics`, `engine-xpbd`, `engine-render-rt`, `engine-ai`, others |
| world-suite | done | expansion-baseline | external World manager (historical) | `crates/engine-{tilemap,pcg,streaming,terrain,foliage,water,world-render}` |
| ai-gameplay-scripting | done | parity-wave | Claude root | `crates/engine-{ai,gameplay,script,graph}` |
| audio-anim-editor | done | parity-wave | Claude root | `crates/engine-{audio,animation,editor,editor-graph,editor-settings,sequencer,voice-audio}` |
| platform-services | done | audio-anim-editor | Claude root | `crates/engine-{xr,ml,video,online}` |
| render-round2 | done | world-suite, parity-wave | Claude root | `crates/engine-render-*`, `engine-material-graph`, `engine-mesh-lod`, `engine-world-render` |
| pending-gate | done | world-suite, ai-gameplay-scripting, audio-anim-editor, platform-services, render-round2 | Claude root | workspace |
| engine-facade | done | pending-gate | Claude root | `crates/engine`, `crates/engine-tooling/src/compiler/`, `templates/game/` |
| ci-all-platforms | done | engine-facade | Claude root | `.github/workflows/ci.yml`, `scripts/ci/` |
| platform-runtime | done | ci-all-platforms | Claude root | `crates/engine-project/src/persistence/`, `crates/engine-video/`, `crates/engine-tooling/src/runtime_entry.rs` |
| packaging-release | done | platform-runtime | Claude root | `crates/engine-tooling/src/packaging/`, `.github/workflows/release.yml`, `scripts/package/` |
| steam-core | done | engine-facade | Claude root | `crates/engine-steam/`, `crates/engine-project/src/persistence/` |
| steam-net-lobbies | done | steam-core | Claude root | `crates/engine-steam/`, `crates/engine-network/` |
| steam-input-workshop | done | steam-core | Claude root | `crates/engine-steam/`, `crates/engine-project/src/content_roots*` |
| steam-packaging | done | steam-net-lobbies, steam-input-workshop, packaging-release | Claude root | `crates/engine`, `crates/engine-tooling/src/packaging/steam.rs`, `crates/engine-mcp/src/tools/` |
| runtime-perf | done | pending-gate | Claude root | `crates/engine-project/src/runtime/`, `crates/engine-project/src/rendering3d.rs` |
| acoustics-cathedral | done | advanced-engine, standards-batch-0 | Claude root (implementer leaf, fix round) | `crates/engine-audio` (incl. `README.md`), `crates/engine-acoustics` (incl. `Cargo.toml`, `README.md`), `crates/engine-acoustics-gpu`, `crates/engine-project/src/acoustics*`, `crates/engine-project/tests/acoustics.rs`, `crates/engine-mcp/src/tools/acoustics.rs`, `crates/engine-mcp/tests/acoustics.rs`, `docs/acoustics.md`, `docs/mcp.md`, `docs/spatial-audio-design.md` |
| acoustics-sweep | done | acoustics-cathedral | Claude root (PR #21, merged 7849027) | `crates/engine-acoustics/tests/sweep.rs`, `docs/acoustics.md` |
| standards-batch-0 | done | — | Claude root (PR #15) | `Cargo.toml`, `crates/*/Cargo.toml`, `deny.toml`, `.github/workflows/ci.yml`, `docs/coding-standards.md`, `docs/testing.md` |
| std-errors-core | done | standards-batch-0 | Claude root (PR #19, merged 6e9859b) | `crates/engine-core/`, `Cargo.toml` `[workspace.dependencies]` (`thiserror`) and `[workspace.lints.rust]` (check-cfg for `engine_typed_result`), `scripts/ci/check-typed-result.sh` (new), `scripts/ci/check-anyhow-reexport.sh` (new), the typed-result job in `.github/workflows/ci.yml`, `docs/coding-standards.md` (errors section) |
| std-foundations | in progress | std-errors-core | Claude root (branch `refactor/std-foundations`) | `crates/engine-{core,ecs,log,graph,material-graph,editor-graph,editor-settings,platform}`, `crates/engine`, `docs/coding-standards.md` (crate procedure section) |
| std-project-split | pending | std-errors-core, acoustics-cathedral, thread-affinity | unassigned (architect, then lead) | `crates/engine-project/`, new split crates, `Cargo.toml` `[workspace] members` |
| std-render | pending | std-foundations | unassigned | `crates/engine-render{,-pipeline,-rt,-wgpu,-post-effects,-hiz}`, `crates/engine-{world-render,ui-render,physics-render}` |
| std-desktop-tooling | pending | std-foundations, std-project-split, acoustics-cathedral, thread-affinity, simd-baseline | unassigned | `crates/engine-{desktop,editor,tooling,mcp}` |
| std-simulation | pending | std-foundations | unassigned | `crates/engine-{physics,xpbd,fluids,destruction,navigation,ai,gameplay,animation,pcg,terrain,foliage,water,tilemap,mesh-lod,ml,sequencer,script}` |
| std-audio | pending | std-foundations, acoustics-sweep | unassigned | `crates/engine-{audio,acoustics,acoustics-gpu,voice-audio,video}` |
| std-network-platform | pending | std-foundations | unassigned | `crates/engine-{network,net-nat,net-predict,net-quic,net-replication,net-voice,online,steam,locale,text,assets,streaming,xr,dlss}` |
| std-errors-contract | pending | platform-closeout, std-foundations, std-render, std-desktop-tooling, std-simulation, std-audio, std-network-platform, std-project-split, render-pipelining, simd-baseline | unassigned | `crates/engine-core/` (alias, re-export, `engine_typed_result` cfg, expand bridge), `Cargo.toml` `[workspace.lints.rust]` (removes the `engine_typed_result` check-cfg), `crates/engine/src/lib.rs` (re-export), `scripts/ci/check-typed-result.sh`, the typed-result job in `.github/workflows/ci.yml`, `templates/game/`, `examples/`, `docs/using-the-engine.md`, `docs/architecture.md`, `docs/profiling.md`, `README.md` (game-code sample) |
| std-perf | pending | std-render, std-project-split | unassigned | `benches/` in `crates/engine-render-pipeline` and in the crate that holds runtime extraction after the split; `Cargo.toml` `[profile.release]` |
| platform-closeout | done | steam-packaging, packaging-release | Claude root (PR #17) | `README.md`, `docs/platforms.md`, `docs/building.md`, `docs/steam.md` |
| macos-signing | blocked (no Apple Developer ID account or signing secrets) | platform-closeout, simd-baseline | user (account), then unassigned | `.github/workflows/release.yml`, `crates/engine-tooling/src/packaging/macos.rs`, `docs/desktop-packaging.md`, `docs/steam.md` |
| hw-verification | pending | pending-gate, steam-input-workshop | user (devices), root records | `docs/hardware-verification.md` (new) |
| editor-open-project | pending | std-desktop-tooling, std-project-split | unassigned (optional) | `crates/engine-editor/src/portable/`, `crates/engine-editor/src/lib.rs`, `crates/engine-editor/Cargo.toml`, `crates/engine-tooling/src/cli/editor.rs`, the user-data accessor in the project crate (`persistence`), `Cargo.toml` `[workspace.dependencies]` (`rfd`), `docs/editor.md`, `docs/portable-editor.md`, `docs/commands.md` |
| thread-affinity | in progress | pending-gate | Claude root (implementer leaf) | new crate `crates/engine-cpu/` (topology, pinning, pool setup), `Cargo.toml` (members, `[workspace.dependencies]`), the pool set-up in the runtime construction under `crates/engine-project/src/runtime/` (the one choke point every host passes through), the `threads` field in the project manifest schema and in the player settings under `crates/engine-project/src/persistence/`, added lines in `[workspace.dependencies]` (`bevy_tasks`; a shared section, merged like `Cargo.lock`), `docs/threading.md` (new), `docs/coding-standards.md` (unsafe crate list, if a new FFI crate is needed) |
| simd-baseline | pending | thread-affinity, std-errors-core | unassigned (user decision) | `.cargo/config.toml` (x86_64 targets), `templates/game/.cargo/config.toml` (new), `crates/engine-cpu/` (CPU check and baseline guard test), `crates/engine-tooling/src/compiler/` (rustflags on generated-runtime and packaging builds, CPU check in the generated `main`), the engine CLI `main` and the `engine-desktop` runner entry (CPU check call), `.github/workflows/ci.yml` (`-D warnings` out of `RUSTFLAGS`), `.github/workflows/release.yml`, `scripts/ci/check-typed-result.sh` and `scripts/ci/rustflags.sh` (new), `docs/building.md`, `docs/platforms.md`, `docs/desktop-packaging.md`, `docs/threading.md` |
| render-pipelining | pending | std-foundations, std-render, std-desktop-tooling, std-project-split, thread-affinity | unassigned (user priority) | `crates/engine-core/src/app.rs` (tick lifecycle, render-world hand-off), `crates/engine-project/src/runtime/` (`retained.rs` `ExtractionDelta` consumer), `crates/engine-desktop/src/runner.rs`, `crates/engine-desktop/src/renderer/`, `crates/engine-desktop/src/pacing.rs`, `crates/engine-desktop/src/interpolation.rs`, `crates/engine-desktop/src/dlss.rs` (frame-generation hand-off), `crates/engine-cpu/` (render-thread placement), `docs/architecture.md`, `docs/rendering-architecture.md`, `docs/profiling.md`, `docs/threading.md` |
| video-sprite-streams | pending | platform-services, std-project-split, std-render, std-audio | unassigned (coarse) | area: project video adapter, 2D sprite extraction, `crates/engine-video`, `docs/video.md` |
| dlss-completion | pending | render-round2, std-render, std-desktop-tooling, std-network-platform, render-pipelining | unassigned (coarse) | area: `crates/engine-dlss`, `crates/engine-desktop/src/renderer/`, `crates/engine-render-rt` |
| dlss5-neural | blocked (no NVIDIA neural-rendering SDK or runtime access; user confirmed 2026-10-24) | dlss-completion | user (access) | area: `crates/engine-dlss` |
| render-lightmap-baker | pending | render-round2, std-render, std-desktop-tooling, std-project-split | unassigned (coarse) | area: new baker crate or `crates/engine-tooling`, `crates/engine-render-pipeline`, project asset and UV2 import, `docs/rendering-lights.md` |
| render-effects-followups | pending | render-round2, std-render, std-project-split, std-desktop-tooling, render-pipelining | unassigned (coarse) | area: `crates/engine-render-pipeline` (atmosphere, fog, clouds, particles, decals), project authoring (`particles.rs`, schema components, `runtime/render3d.rs`), `crates/engine-desktop/src/renderer/` (atmosphere, decals), `docs/rendering-{atmosphere,fog,clouds,particles,decals}.md` |

User decisions recorded 2026-12-20: refactors go first, so every feature node that
touches a crate depends on the `std-*` node that owns that crate; parallel
implementers are allowed; the v0.2.0 breaking boundary (removing `engine_core::anyhow`,
adding `#[non_exhaustive]`) is approved; `rfd` is allowed for the editor's native file
dialog; build directories live at `F:/Build-Targets/<checkout-or-task-id>`. Rows
marked coarse are re-planned into detailed nodes before they start; their edges to
`std-*` nodes already hold.

Housekeeping done 2026-12-20: 34 local branches whose work was on `main` (merged or
patch-equal) were deleted; kept `codex/ai-scripting` (2 unique commits, superseded V0
WIP) and `claude/parity-platform-services-video` (integrated as `2bdf9bb` in rewritten
form). The untracked root files `PACKAGE.txt`, `run.sh`, `runtime` (U+F00D suffix) and
`generation.json` were deleted from the main checkout (audit F11 stray files resolved).

Merge order as an edge: `acoustics-cathedral` depends on `standards-batch-0` because
both edit `crates/engine-acoustics/Cargo.toml` and the user ordered PR #15 first.
Satisfied: PR #15 merged as `bb113e2`, and the cathedral branch merged `main` at `61efd64`.

Exception to refactors first: `acoustics-sweep` runs before `std-audio` (only a new
test file and a docs table); `std-audio` depends on the sweep instead, so the sweep's
test is refactored with the crate.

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
  remains open (node `dlss-completion`). Its "known remaining boundaries" (crowd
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
  `std-perf`); lightmaps consume supplied data only (node `render-lightmap-baker`).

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

- Outcome: facade merged `d463fe2`; `engine run` and editor play reuse a game's git
  engine dependency `e88e37c`, hardened `5b87004`; template compiled in CI by
  `scripts/ci/check-template.sh`. Tag `v0.1.0` published (`7beaac1`).

## Node ci-all-platforms: CI repair and green Linux/macOS gate (P1-P4)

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
  ticks where its comment says 7 s (carried into `std-project-split`, which owns the file).

## Node platform-runtime: macOS data root, bundled FFmpeg, bundled game lookup (P5)

- Outcome: PR #6, run 42397376437, merged `b365316`.

## Node packaging-release: archives, AppImage, .app, release workflow (P6-P9)

- Outcome: P6 PR #7 merged `4721062`; P7 PR #8 merged `de25aa5`; P8 PR #10 merged
  `cd9cc42` (universal, ad-hoc signed, `codesign --verify --deep` passes); P9 PR #13
  merged `57bc0a7`, `workflow_dispatch` run 42462203751 green with all artifacts.

## Node steam-core: Steam skeleton, real backend, host, stats, cloud (S1-S5)

- Outcome: `3502177`, `c469ded`, `a6a28e8`, `671f286`, `f9d4843`, critic improvements
  `1738deb`, `47ca68a`, `577f025`. Default builds contain no `steamworks` (CI asserts).

## Node steam-net-lobbies: Networking Sockets transport and lobbies (S6-S7)

- Outcome: transport `febd5e9`; lobbies `6d8f614` merged `2a09345`; critic round 2
  `c2711b5`.

## Node steam-input-workshop: Steam Input, Workshop, content roots (S8-S10)

- Outcome: input `cb19b53`, Workshop `795afda`, content roots design `5698f99` and
  implementation `e3d8e83`, critic fixes `c9deabf`.
- Handoff notes: the live subscribe-install-load check on App 480 needs a prepared
  item and changes the account; moved to `hw-verification`.

## Node steam-packaging: facade feature, depot format, Steam CI rows (S11)

- Outcome: Windows parts merged `a6982c6`; remainder PR #14 merged `6990336`; main CI
  42558066575 green and `workflow_dispatch` release 42558335188 green with all three
  Steam depot rows.

## Node runtime-perf: runtime query and extraction performance

- Objective: unplanned performance work requested for Recursio: runtime walks only
  entities with engine components; meshes extracted once per handle, culled before
  copying, per-entity records retained.
- Outcome: `3a768de`, PR #11 `8224014`, PR #12 `9bea764`.

## Node acoustics-cathedral: 8 bands, diffraction, 64 taps

- Objective: move acoustics from 4 to 8 octave bands (63 Hz-8 kHz) with migration of
  4-band documents and materials, edge diffraction of the direct path (first and
  second order), up to 64 early-reflection taps with exact tap timing, and FFT
  comb-filter tests through the real mixer.
- Edge notes: `advanced-engine` supplies the acoustics crates, the parameter
  publisher and the band contract this node widens. `standards-batch-0` is a
  merge-order edge (both edit `crates/engine-acoustics/Cargo.toml`), satisfied: PR #15
  merged as `bb113e2` and this branch merged `main` at `61efd64`.
  `std-project-split`, `std-desktop-tooling` and `std-audio` wait for this node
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
  `std-audio` waits for this node because it owns `crates/engine-acoustics/`.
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
  `std-desktop-tooling`'s handoff) and `bash scripts/ci/check-anyhow-reexport.sh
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
  `std-desktop-tooling` lands. Test, example and bench targets get the typed check only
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

## Node std-foundations: standards batch 3f, foundations template

- Objective: bring `engine-core`, `engine-ecs`, `engine-log`, `engine-graph`,
  `engine-material-graph`, `engine-editor-graph`, `engine-editor-settings`,
  `engine-platform` and `engine` to the standard and write the per-crate procedure the
  other batches follow.
- Edge notes: consumes the error decision and `engine_core::Error` from
  `std-errors-core`.
- Procedure (the template; each step has a boolean check):
  1. Errors (F1): replace `anyhow` in the crate's public API and internals with a
     `thiserror` enum (or `engine_core::Error` where the crate only forwards), drop
     `anyhow` from `[dependencies]`. Rule: code that returns `engine_core::Result`
     must compile under both aliases (use `?`, `engine_core::Context` and
     `Error::msg`, never `anyhow!`/`bail!`; `Err(Error::msg(..))?` (not `.into()`, which trips
     `clippy::useless_conversion` under `engine_typed_result`) and a plain
     `?` work under both through the bridge's `From<Error> for anyhow::Error`). One
     residual: `.context(..)` on a `Result<T, anyhow::Error>` (engine-core's own
     default-alias results) needs `.map_err(IntoStdError::into_std).context(..)`. The rule covers the whole crate directory,
     not only `src`: tests, benches, examples and game-source string fixtures that are
     compiled at runtime (for example the `configure` fixtures in `engine-tooling`
     tests) return `engine_core::Result` using only `?`, `Error::msg` and `Context`,
     because nothing type-checks them under the typed alias before the contract step.
     Check: `cargo tree -e normal -i anyhow -p <crate> --depth 1 --locked` does not list
     the crate, `rg -n "anyhow" crates/<crate>/src` prints nothing (for a crate that
     keeps `anyhow`, such as `engine-tooling`, only its own dependency, never the
     re-export),
     `bash scripts/ci/check-anyhow-reexport.sh crates/<crate>` passes (src, tests,
     benches, examples, READMEs and string fixtures), and
     once step 6 marks
     the crate, `bash scripts/ci/check-typed-result.sh` passes (it then includes the
     crate). Exempt until
     `std-errors-contract`: `engine-core` (keeps the re-export, `Error::from_anyhow`, the
     `IntoStdError for anyhow::Error` impl, `From<Error> for anyhow::Error`, the default
     arm of `lift` and the default `Result` alias; its internals already moved in
     `std-errors-core`) and `engine` (re-exports `engine_core::anyhow` in
     `crates/engine/src/lib.rs`); those two crates do steps 2-6 here and step 1 in the
     contract node.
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
- Acceptance checks: steps 1-6 pass for each crate of this node;
  `cargo test -p <crate> --locked` for each; the procedure is a section of
  `docs/coding-standards.md` (only this node edits it).
- Handoff notes: later `std-*` nodes record their per-crate status in their outcome
  here, not in the standards doc, to avoid parallel edits of one file.

## Node std-project-split: engine-project decomposition (audit batch 2, F2c)

- Objective: decompose `engine-project` (223 files, 82,877 non-test lines, 45 `pub mod`,
  31 engine dependencies, 24 of the 66 oversize files) before any per-file splitting,
  then apply the `std-foundations` procedure to the resulting crates.
- Edge notes: consumes the error decision from `std-errors-core` (new crate boundaries
  get their own error enums); waits for `acoustics-cathedral`, which writes
  `crates/engine-project/src/acoustics*`.
- Decision to make first (architect, recorded in this node's handoff): A) split into
  crates along existing module groups (schema/document, runtime, ui_tree,
  simulation/physics, world services, gameplay, networking, render extraction) with
  `engine-project` kept as a re-exporting facade so downstream paths stay compatible;
  B) one crate with `pub(crate)` modules and enforced module boundaries; C) hybrid.
  Criteria: compile time, public surface, downstream breakage (facade, MCP, tooling,
  desktop), test layout.
- Acceptance checks: decision record with rejected options; each resulting crate
  passes procedure steps 1-6 of `std-foundations`; `cargo test --workspace --locked`;
  template and examples scripts pass; the comment in
  `crates/engine-project/tests/physics_destruction.rs` matches its 550-tick run
  (moved here from the platform plan's P3 follow-up because this node owns the file).
- Handoff notes: roadmap-scale; split into area sub-nodes here once the decision lands.

## Node std-render: standards batch 3a, render crates

- Objective: apply the `std-foundations` procedure to the render crates, including
  `engine-render-pipeline/src/pipeline.rs` (2335 lines; `render_view_with_visibility`
  526 lines), `builtin/mesh.rs` (`prepare` 528 lines), `lighting.rs`, `post/gpu.rs`
  (`encode` 308 lines); F13 shader deduplication of `engine_light_contribution`,
  `engine_direct_lighting`, `engine_indirect_lighting`, `engine_world_from_local` and
  `pcg` through the existing `#import` composition.
- Edge notes: consumes the procedure and engine-core error type from `std-foundations`.
- Acceptance checks: per-crate checks from `std-foundations`; naga validation tests
  pass for each composed shader module; GPU suites for the touched crates pass with
  `--include-ignored --test-threads=1` on the RTX 5080.

## Node std-desktop-tooling: standards batch 3b, desktop, editor, tooling, MCP

- Objective: the `std-foundations` procedure for `engine-desktop` (`renderer/mod.rs`
  2228, `rt.rs` 1311, `runner.rs` 858; `super_resolve` parameters), `engine-editor`
  (F6 `// SAFETY:` in `native/messages.rs`, `smoke.rs`, `window.rs`), `engine-tooling`,
  `engine-mcp` (25 oversize `tools()` registries: justify as data tables or split per
  tool). `engine-tooling` and the `engine-desktop` runner keep `anyhow` (procedure
  step 1 applies to `engine-desktop`'s library modules only) and convert engine-core
  errors at the boundary with `.map_err(IntoStdError::into_std)?` (for example
  `self.tick(..)?` in `crates/engine-desktop/src/runner.rs:513`), which type-checks
  under both aliases and so passes both the default build and the scoped `--lib`
  typed check; never through `Error::from_anyhow` or a plain `?`. The contract step
  deletes `from_anyhow`, the `anyhow::Error` impl of the trait and
  `From<Error> for anyhow::Error` (so a plain `?` into `anyhow` stops compiling), and these call sites
  keep compiling. Check:
  `rg -n "from_anyhow" crates/engine-desktop crates/engine-tooling` prints nothing.
- Edge notes: consumes the procedure from `std-foundations`; consumes the final
  project crate layout from `std-project-split` (these crates import it); waits for
  `acoustics-cathedral`, which writes `crates/engine-mcp/tests/acoustics.rs`; starts
  after `simd-baseline`, which writes `crates/engine-tooling/src/compiler/` first
  (recorded user-decision exception to refactors-first, as for `thread-affinity`).
- Acceptance checks: per-crate procedure checks; `cargo test -p engine-mcp --locked`
  tool-count fixtures unchanged unless intentionally updated; examples script passes.
- Handoff notes: known users of the `engine_core::anyhow` re-export outside `src`
  that step 1's `check-anyhow-reexport.sh` must clear: `crates/engine-editor/tests/controller.rs:8`
  and `crates/engine-editor/tests/controller_behavior.rs:7`; the runtime-compiled game
  fixture in `crates/engine-tooling/tests/runtime_pipeline.rs:88-90`
  (`engine_core::anyhow::anyhow!` becomes `engine_core::Error::msg`). The `configure`
  fixtures in `crates/engine-tooling/tests/mcp_exec.rs:117` and
  `crates/engine-tooling/tests/editor_hot_reload.rs:83` return `engine_core::Result`
  with `?` only; keep them that way (the script cannot see a future `bail!`). Inside
  `src` the re-export is used by `engine-editor` (`lib.rs`, `controller.rs:6-8` and
  `native/mod.rs:13-15`, both rustfmt-split `use engine_core::{..}` groups,
  `native/win.rs`, `portable/mod.rs`) and `engine-tooling` (`cli/build.rs`,
  `cli/errors.rs`, `cli/run.rs`, `mcp_tools/support.rs`, `play_host.rs:9-11`, a split
  group, `runtime_entry.rs`); tooling switches to its own `anyhow` dependency there.
  Outside these crates, `examples/first-project/src/lib.rs:3` (an
  `engine::core::{..}` group) is cleared by `std-errors-contract` with the other
  examples. Found with `rg -U` using the script's pattern on e121afe.

## Node std-simulation: standards batch 3c, simulation and gameplay crates

- Objective: the procedure for the simulation, gameplay, world and scripting crates
  listed in the table, including `engine-physics` vehicle `step_vehicle` (369 lines),
  the string-literal error in `engine-physics/src/dim2.rs`, bare unwraps in
  `engine-navigation/src/crowd.rs`, `engine-script/src/graph/compile.rs` (1609) and the
  VM dispatch match.
- Edge notes: consumes the procedure from `std-foundations`.
- Acceptance checks: per-crate checks; `cargo test --workspace --locked`.

## Node std-audio: standards batch 3d, audio and acoustics crates

- Objective: the procedure for `engine-audio`, `engine-acoustics`,
  `engine-acoustics-gpu` (F6 `device.rs`), `engine-voice-audio`, `engine-video`.
- Edge notes: consumes the procedure from `std-foundations`; writes the same crates as
  `acoustics-cathedral` and `acoustics-sweep` (`crates/engine-acoustics/tests/`), so it
  starts after the sweep, which itself follows the cathedral.
- Acceptance checks: per-crate procedure checks; acoustics GPU parity suite as in
  `acoustics-cathedral`; `cargo test -p engine-acoustics --test sweep --locked`.

## Node std-network-platform: standards batch 3e, network and platform services

- Objective: the procedure for the network, online, Steam, locale, text, assets,
  streaming, XR and DLSS crates; F9 move `engine-network/src/contract.rs` behind a
  `testing` feature (or a test-support crate) and the Steam `FakeBackend` likewise;
  F6 `// SAFETY:` in `engine-xr/src/vulkan.rs`, `engine-dlss/src/native.rs`,
  `engine-dlss/src/framegen/native.rs`.
- Edge notes: consumes the procedure from `std-foundations`.
- Acceptance checks: per-crate checks; `cargo clippy -p engine-steam --features steam
  --all-targets --locked -- -D warnings`; default `cargo tree -p engine` has no
  `steamworks`.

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
  targets under the typed alias), or remove it, and remove `anyhow` from the `engine` facade re-exports (`crates/engine/src/lib.rs`), move
  the template and examples to `engine_core::Error`, and mark the v0.2.0 boundary
  (approved by the user 2026-12-20). This is procedure step 1 for `engine-core` and
  `engine`.
- Edge notes: `platform-closeout` (shared `README.md`, whose game-code sample this node updates) lands first; `simd-baseline` (writes `templates/game/.cargo/config.toml` and `ci.yml`) lands first; consumes the migrated crates from every node that migrates errors:
  `std-foundations`, `std-render`, `std-desktop-tooling`, `std-simulation`,
  `std-audio`, `std-network-platform` and `std-project-split`; until all are done some
  crate still uses `engine_core::anyhow`.
- Acceptance checks: `rg -n "anyhow" crates/engine-core/src crates/engine/src` prints
  nothing; `rg -n "typed-result|engine_typed_result" crates scripts .github Cargo.toml`
  prints nothing (the check-cfg declarations and the script go too);
  `rg -n "anyhow" templates/game examples --glob '*.rs'` prints nothing; as a final
  guard over every file kind,
  `bash scripts/ci/check-anyhow-reexport.sh crates templates examples README.md` passes (today
  it also fails on `crates/engine-core/README.md`, `crates/engine/src/lib.rs` and
  `examples/{desktop-2d,first-project,native-extension,programmable-world}`;
  `templates/` has no match), and
  `bash scripts/ci/check-anyhow-reexport.sh docs --glob '!**/plans/**'` passes (today
  `docs/architecture.md` and `docs/profiling.md` fail it); the CI job runs both
  instead of its per-crate list; goal 4's
  `cargo tree` filter prints nothing; `cargo test --workspace --locked`;
  `bash scripts/ci/check-template.sh`; `bash scripts/ci/check-desktop-examples.sh`;
  `docs/using-the-engine.md` describes the v0.2.0 change for game code. Root tags
  v0.2.0 after merge.

## Node std-perf: measured performance improvements (audit batch 4, F12, F5 profile)

- Objective: add benchmarks and an allocation counter, then make measured changes:
  per-frame view clone and `String` feature keys in `render_view_with_visibility`,
  `&Vec<T>` parameters, a release profile chosen by measurement, and the first
  performance numbers for Hi-Z culling and runtime extraction.
- Edge notes: consumes the split render pipeline files from `std-render` and the
  project crate layout from `std-project-split` (benches go into the crate that holds
  runtime extraction after the split).
- Decisions inside the node: benchmark harness (criterion or divan; new dev
  dependency, root approval); `panic = "abort"` only if `EngineApp` supervision does
  not rely on unwinding.
- Acceptance checks: `cargo bench -p engine-render-pipeline` before/after numbers and
  per-frame allocation counts recorded in this node's outcome; each change shows a
  measured improvement or is reverted; `cargo build --release -p engine-tooling
  --locked` with the chosen profile; workspace tests pass.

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
  to `std-project-split`, which owns that file.

## Node macos-signing: Developer ID signing and notarisation

- Objective: sign the `.app` (plain and Steam variant) with a Developer ID, notarise
  and staple in `release.yml`, including the library-validation entitlement the
  Steam variant needs ([Steam](../steam.md#macos-signing-outcome)).
- Edge notes: consumes the finished Steam doc from `platform-closeout` (same file);
  starts after `simd-baseline`, which may write `release.yml` (x86_64 rustflags).
- Acceptance checks: a `workflow_dispatch` release run with the secrets passes
  `codesign --verify --deep --strict`, `spctl -a -vv` (accepted, Developer ID) and
  `xcrun stapler validate` for both variants.
- Handoff notes: wiring for the secrets exists from P8; blocked until the user has an
  Apple Developer account and adds the secrets.

## Node hw-verification: hardware-only and account checks

- Objective: run and record the checks no headless test can establish, in one new
  doc this node alone writes: `docs/hardware-verification.md` (a table: ISO date
  first, then check, machine, result pass/fail/not available, notes). Feature docs are not edited here.
- Edge notes: consumes the features from `pending-gate` and the Workshop content roots
  and Steam host integration from `steam-input-workshop` and its ancestors.
- Checks: OpenXR headset session ([XR](../xr.md)); microphone capture test
  (`engine-voice-audio`, ignored); audible output on a device ([audio streaming](../audio-streaming.md));
  HDR presentation on an HDR monitor ([HDR output](../rendering-hdr-output.md));
  interactive editor use and physical keyboard, controller and assistive devices
  ([portable editor](../portable-editor.md), [accessibility](../accessibility.md));
  DLSS Frame Generation on-screen pacing ([DLSS](../dlss.md)); live Workshop
  subscribe-install-load on App 480 with an item carrying `content.json`
  ([Steam](../steam.md)); Steam closed with `steam.required: true`: the Steam-variant
  runtime exits with code 4 before any window or GPU device, and with
  `required: false` it runs with state `not_running` and exits 0 (platform plan S3,
  never run locally; [Steam](../steam.md)); interactive runs on real Linux and macOS
  machines.
- Acceptance checks: goal 5; each check above has one row. The roadmap links it; feature docs and
  `docs/README.md` are not edited by this node.

## Node thread-affinity: CPU core binding for the engine's thread pools

- Objective: the ECS compute pool and the async-compute and IO pools can be bound to
  chosen physical cores, as a project setting and a player-facing runtime setting
  (applied at start-up; a change needs a restart). Modes:
  - `auto` (default, user decision 2026-12-20): resolved from the detected
    architecture at start-up. Uniform CPU: compute workers = physical cores - 1, no
    pinning. Hybrid P/E: compute workers = P physical cores - 1, restricted as a set
    to the P cores; IO and async-compute restricted to the E cores (to the P set when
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
    any fallback are logged;
  - `all`: every logical core, no pinning (the behaviour before this node);
  - `count(n)`: n worker threads, each pinned to a distinct logical core picked at
    random from the allowed set (seed logged);
  - `performance`: only performance cores (set restriction);
  - `efficiency`: only efficiency cores (set restriction);
  - `physical`: one thread per physical core, pinned to one logical sibling
    (simultaneous multithreading siblings left free).
- Design: a new crate `engine-cpu` detects the topology (logical to physical core map,
  core class P/E, L3 cache domains and their sizes, processor groups beyond 64 logical
  cores on Windows) and restricts or pins the current thread. Set restriction uses
  Windows CPU Sets (group affinity as fallback) and the Linux affinity mask;
  one-thread-one-core pinning is only for `count(n)` and `physical`. Prefer a vetted dependency that passes `cargo deny`; if none gives
  the core class safely, `engine-cpu` becomes a sixth audited FFI crate under the
  coding-standards unsafe procedure (Windows `GetLogicalProcessorInformationEx`
  efficiency class and `SetThreadGroupAffinity`; Linux sysfs `cpu_core`/`cpu_atom`
  or `cpufreq` capacity and `sched_setaffinity`). The pools are built before the
  first tick with `bevy_tasks` `TaskPoolBuilder::on_thread_spawn`, in the engine-project
  runtime construction before `app.startup()`, the one choke point for the desktop
  runner, the headless and packaged `runtime_entry.rs` path, editor play and MCP;
  `engine-core` is not touched. `bevy_tasks` is pinned to the exact version `bevy_ecs`
  uses (a second version would make pinning a silent no-op). The allowed set is the
  process affinity mask (Windows process and group affinity; Linux
  `sched_getaffinity`, which reflects cgroup cpusets), so containers work. The pools
  are process-global `OnceLock`s that bevy initialises lazily on the first parallel
  schedule run: after `get_or_init` the runtime compares `thread_num()` and the stored
  mode with the request and logs a warning on a mismatch (never panics). The setting
  is per process: a second project opened in the same editor process inherits the
  first pool. Fallbacks are explicit and logged: a CPU with one core class makes
  `performance` equal `all` and `efficiency` fall back to `all`; macOS has no hard
  affinity, so pinning is skipped with a warning and only the thread count and
  quality-of-service class apply; `count(n)` above the allowed set clamps.
- Edge notes: `pending-gate` supplies the runtime and settings it hooks into.
  Recorded exception to refactors-first: the user asked for this directly on
  2026-12-20; it writes no file a running node owns (`engine-core` stays with
  `std-errors-core`); the edges to `std-project-split` and `std-desktop-tooling`
  encode that they start after it, since it writes their crates.
- Acceptance checks: `cargo test -p engine-cpu` covers mode resolution on recorded
  topologies (hybrid 8P+16E with SMT on P only, homogeneous SMT, no SMT, more than 64
  logical cores, single core, 2 cores without SMT, 1P+4E, AMD dual-CCD X3D 8+8 with
  SMT, ordinary dual-CCD 8+8 (expected: compute in one domain), 2x4-core equal L3
  (expected: whole machine), a VM without L3 data, Apple 4P+4E)
  through a pure function from (mode, topology, allowed
  set) to a pool plan (thread count and per-thread core list), never the global pools;
  an ignored host test in its own test binary builds the global pools, pins a thread
  per mode and reads the restriction back (Windows: `GetThreadSelectedCpuSets` for set
  modes, affinity for pinned modes; Linux: the affinity mask), and asserts that a thread
  spawned after set-up keeps the process mask; a test in its own test
  binary covers the already-initialised mismatch warning; `cargo tree -i bevy_tasks --workspace --locked`
  lists one version; a frame-time benchmark (own binary, a fresh process per mode; a
  parallel ECS workload of 100k entities and 4 parallel systems, 200 warm-up then 2000
  measured frames) records the mean and 1%-low table per mode in `docs/threading.md`
  and in this node's outcome; `docs/threading.md`
  documents modes, `auto` per architecture, fallbacks, the per-process scope and the
  restart rule;
  workspace clippy `-D warnings`, fmt-check and `cargo deny --locked check` pass.
- Handoff notes: dedicated threads (audio, decode workers, acoustics service, ML
  runtime) keep their own threads; `engine-cpu` exposes `pin_current_thread` so a
  later node can bind them. `auto` is the default by user decision; the benchmark
  numbers inform later tuning of its rules.

## Node simd-baseline: ship with AVX2 and FMA (x86-64-v3)

- Objective: x86_64 builds (Windows, Linux, Intel macOS) target `x86-64-v3` (AVX, AVX2,
  FMA, BMI1/2, F16C, MOVBE) so the compiler vectorizes engine and game code. User
  decision (2026-12-20): AVX is required to ship. AVX-512 is not a baseline (Intel
  hybrid consumer chips disable it). aarch64 (NEON) and wasm32 are unaffected.
- Design:
  - Flags in the repo: `[target.x86_64-pc-windows-msvc]`,
    `[target.x86_64-unknown-linux-gnu]` and `[target.x86_64-apple-darwin]` gain
    `rustflags = ["-C", "target-cpu=x86-64-v3"]` in `.cargo/config.toml` (keeping the
    existing `rust-lld` linker line).
  - `RUSTFLAGS` replaces config rustflags entirely (Cargo uses one source), so any
    build that sets it silently drops the baseline. CI jobs and scripts stop putting
    `-D warnings` in `RUSTFLAGS` (today `ci.yml` lines 52 and 199): warnings are denied
    through `cargo clippy ... -- -D warnings` and the workspace `[lints]`. Scripts that
    must set `RUSTFLAGS` (`check-typed-result.sh` with `--cfg engine_typed_result`)
    build it through a shared helper, `scripts/ci/rustflags.sh`, which appends
    `-C target-cpu=x86-64-v3` on x86_64 hosts.
  - Game projects outside the repo, both routes: `templates/game/.cargo/config.toml`
    carries the same three `[target.<triple>]` rustflags, so a game built with plain
    `cargo` gets them; and `engine-tooling`'s compiler passes
    `--config 'target.<triple>.rustflags=["-C", "target-cpu=x86-64-v3"]'` on its cargo
    invocations for generated runtimes and packaging (`engine run`,
    `engine project package`), so older projects without the template config agree. A
    user `RUSTFLAGS` still overrides both; the guard test below catches it in CI, and
    the start-up check catches it nowhere (the binary then simply lacks the baseline).
  - Start-up CPU check, homed in `engine-cpu`: if `is_x86_feature_detected!` reports no
    `avx2` or `fma`, it returns a clear error ("this CPU does not support AVX2/FMA,
    required by this game"). It runs as the first statement of every `main`: the
    generated runtime `main` that `engine-tooling` emits, the engine CLI `main`, and the
    `engine-desktop` runner entry, not only `Runtime::start`. Residual risk, stated in
    `docs/platforms.md`: compiler-vectorized code that runs before `main` (static
    initializers, the Rust runtime start-up, dynamic-library constructors) can still
    fault with an illegal instruction on such a CPU; packages ship `run.cmd`/`run.sh`
    and the runtime exe, with no baseline-compiled launcher.
  - macOS: CI runs the x86_64 slice under Rosetta (`arch -x86_64`). Rosetta exposes
    AVX2 only on macOS 15 and later; the `macos-26` runner qualifies. Local Intel-slice
    runs on older macOS under Rosetta fault; `docs/platforms.md` says so.
- Edge notes: `thread-affinity` owns `engine-cpu`; `std-errors-core` (in progress,
  PR #19) writes `ci.yml` and `check-typed-result.sh` first. This node writes
  `crates/engine-tooling/src/compiler/` before `std-desktop-tooling` (recorded
  user-decision exception to refactors-first, as for `thread-affinity`),
  `templates/game/` and `ci.yml` before `std-errors-contract`, and `release.yml` before
  `macos-signing`.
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
    and the Rosetta note.
- Handoff notes: GitHub-hosted runners support AVX2. Measure before and after on the
  benchmark scenes; if E cores fall further behind P cores with AVX2, revisit the `auto`
  rules.

## Node render-pipelining: render on its own thread, overlapped with simulation

- Objective: the desktop runner overlaps redraw K's presentation work with redraw K+1's
  fixed ticks, so frame time approaches max(simulation, presentation) instead of their
  sum. User priority (2026-12-20): the user assumed it existed; it does not. Today
  `Runner::redraw` (`engine-desktop/src/runner.rs`) runs the fixed ticks the banked time
  allows (each `EngineApp::tick` runs Update, PostUpdate, Extract and Render in order),
  records the sprite layer of the last two ticks (`extract_scene_sprites`), then once per
  presented frame builds the scene (`extract_scene_frame`) and encodes and submits it
  (`renderer.present_scene(&scene, Some(render_world))`), all on the winit main thread.
  `ExtractionDelta` in `engine-project/src/runtime/retained.rs` was designed as the unit
  a render thread would receive but has no consumer. The unit is a presented frame,
  which can follow zero or several fixed ticks.
- Design to settle in the node (architect first): the sync point is engine-core Extract
  plus `extract_scene_frame` / `extract_scene_sprites` on the main thread; the scene,
  the render world (or retained records plus the delta) and the engine-core Render stage
  then move to a render thread that runs `present_scene` (encode and submit) while the
  main thread runs the next redraw's ticks; the next sync point waits for the previous
  presentation to release its inputs. One frame of added latency; configurable off
  (`pipelined: false` keeps today's order for tools, tests, headless and editor play).
  Render systems may only touch render-world data, enforced by the type system; stop
  requests and render errors cross the thread boundary; frame pacing, interpolation,
  DLSS frame generation and present stay correct. Platform risk: presenting off the
  winit main thread (wgpu surfaces are `Send`, but macOS Metal presentation needs a
  host check; fall back to `pipelined: false` there if it fails). In `auto` thread
  affinity the render thread joins the compute core set and is excluded from the
  worker count. The runner reports the overlapped timings.
- Edge notes: `std-foundations` owns `engine-core` (tick lifecycle); `std-render` the
  render crates; `std-desktop-tooling` the desktop runner and renderer;
  `std-project-split` the runtime's retained extraction; `thread-affinity` supplies
  `engine-cpu` placement and pool sizing. `dlss-completion` and
  `render-effects-followups` wait for this node: they write the same renderer and build
  frame generation and pacing on the present thread decided here. `std-errors-contract`
  also writes `engine-core` (`app.rs`) and runs after this node: the contract is a
  mechanical sweep that rebases over the new code, which already compiles under both
  result aliases (user priority keeps this node off the end of the standards work).
- Acceptance checks: a baseline first, on a named reference scene (the
  `programmable-world` example at a fixed window size), with `pipelined: false`:
  runner-level timings per presented frame (fixed ticks, scene extraction,
  `present_scene` CPU time, GPU time, frame time) recorded in this node; with
  pipelining on, the same scene shows frame time at most max(ticks, presentation) plus
  the sync wait plus 10%, recorded; a determinism test drives the redraw path against
  an offscreen presenter (`OffscreenTarget`) or a mock presenter for N redraws with
  pipelining on and off and compares the simulation state hash; the engine-core changes
  pass `scripts/ci/check-typed-result.sh`;
  `engine-core/tests/determinism.rs` still passes; a `compile_fail` doctest (or
  `trybuild` test, dev-dependency named in the node outcome) proves a render system
  cannot reach the simulation world; stop requests and render errors propagate within
  one presented frame; headless and editor-play runs pass with pipelining off; the
  macOS present check is recorded (pass, or fallback taken); workspace clippy
  `-D warnings`, fmt-check and the workspace tests pass.
- Handoff notes: one frame of latency matters for input feel; measure input-to-photon
  before and after and record it.

## Node editor-open-project: editor "Open Project" launcher (optional)

- Objective: `engine editor` with no argument opens a launcher instead of a usage
  error; `engine editor <manifest>` keeps working unchanged.
- Edge notes: refactors first (user decision): consumes the standardised
  `engine-editor`/`engine-tooling` from `std-desktop-tooling` and the project crate
  layout (where the user-data base function lives) from `std-project-split`.
- Design: a small eframe launcher in `crates/engine-editor/src/portable/launcher.rs`
  with a recent-projects list, an "Open project..." button using the `rfd` native file
  dialog (dependency allowed by the user 2026-12-20; add to
  `[workspace.dependencies]`, filter `project.json`) and a manifest path field as a
  fallback, both validated with the existing project loader. Choosing a project calls
  the existing `portable::run` path on the same UI thread (or restarts the eframe app
  with the chosen manifest). Recent list: at most 10 canonical paths in
  `<user data base>/editor/recent.json`, written after a successful open; expose a
  public accessor for the per-OS user-data base (today `pub(crate) fn user_data_base`
  in `engine-project/src/persistence/mod.rs`, or wherever the split put it). New API
  `engine_editor::run_launcher(host)`; CLI `editor` accepts zero or one argument.
- Acceptance checks: unit tests for recent-list bounds, de-duplication, missing-file
  pruning and invalid JSON; an egui harness test (as in the graph-editor tests) that
  types a manifest path and opens it (the dialog itself is not driven in tests);
  `engine editor` with no arguments no longer returns the usage error (CLI test in
  `engine-tooling`); `cargo deny --locked check` passes with `rfd`; docs updated in
  `docs/editor.md`, `docs/portable-editor.md` and `docs/commands.md`.

## Node video-sprite-streams: video on 2D sprites (coarse)

- Objective: decoded video frames as 2D sprite textures, matching the existing 3D
  material texture-stream path.
- Edge notes: consumes the video player and texture-stream contract from
  `platform-services`; refactors first: waits for `std-project-split` (project video
  adapter and sprite extraction), `std-render` (sprite rendering) and `std-audio`
  (`engine-video`).
- Acceptance checks (to refine when re-planned): a sprite bound to a video stream shows
  the decoded frame in a GPU readback test; seek/pause/EOF behave as for 3D streams.

## Node dlss-completion: DLSS Ray Reconstruction and FG presentation (coarse)

- Objective: the items in [DLSS](../dlss.md) "Remaining for renderer integration" plus
  Ray Reconstruction: presentation pacing (present thread or swapchain timing), an
  asynchronous lifetime instead of the per-frame wait, VSync/frame-limit interaction
  and Reflex, an FG-only context, `OutputReal`/UI-alpha/HDR/dynamic-resolution
  parameters, Linux FG runtime packaging, image-quality validation; RR fed by
  `engine-render-rt` noisy lighting with albedo, normal and roughness producers.
- Edge notes: consumes the temporal, HDR and RT pipeline seams from `render-round2`;
  refactors first: waits for `std-render` (`engine-render-rt`), `std-desktop-tooling`
  (`engine-desktop` renderer) and `std-network-platform` (`engine-dlss`).
- Acceptance checks (to refine when re-planned): RR and FG GPU tests on the RTX 5080;
  explicit unsupported errors on other hardware.

## Node dlss5-neural: DLSS 5 neural rendering

- Objective: integrate neural rendering only through an official SDK.
- Edge notes: writes `crates/engine-dlss` after `dlss-completion`.
- Handoff notes: revisit when NVIDIA publishes the SDK and the user has runtime and
  model access; do not infer its ABI.

## Node render-lightmap-baker: lightmap baking (coarse)

- Objective: bake lightmaps (UV2 unwrap, atlas packing, baking, denoising) into the
  existing `indirect` asset format (up to 8 RGB32F lightmaps, `MeshLightmap` atlas
  regions) that the renderer already consumes.
- Edge notes: consumes the lightmap consumption format from `render-round2`;
  refactors first: waits for `std-render` (render pipeline), `std-desktop-tooling`
  (if the baker lives in `engine-tooling`) and `std-project-split` (asset and UV2
  import).
- Acceptance checks (to refine when re-planned): a baked scene renders within a stated
  error of a reference path trace; the compaction WGSL and instance layout stay
  consistent (Hi-Z residual risk).

## Node render-effects-followups: atmosphere, fog, clouds, particles and decals follow-ups (coarse)

- Objective: all open work the replaced plan listed for these effects (old
  `pending-features-plan.md` stage 9 sections) and the feature docs repeat:
  - Atmosphere ([atmosphere](../rendering-atmosphere.md)): multiple scattering and
    precomputed LUTs (sky and twilight are darker than a full model; brute force per
    pixel); aerial perspective on transparent surfaces; extinction reddening of direct
    sunlight on surfaces; the sky feeding ambient, IBL and reflections; more than the
    first directional light.
  - Fog ([fog](../rendering-fog.md)): shadowed in-scatter and light shafts (froxel
    grid); more than the first directional light; more than one noise octave; fog
    volumes; fogging of transparent geometry and the water surface; reflections fogged
    by the reflecting surface distance only.
  - Clouds ([clouds](../rendering-clouds.md)): planet curvature; cloud shadows on the
    ground; light shafts; sun transmittance and planet occultation; reduced-resolution
    march with temporal reprojection; weather; curl/erosion noise; transparent
    geometry neither covered nor hidden by clouds.
  - Particles ([particles](../rendering-particles.md)): scene-depth collisions, soft
    particles, textures, sorting, floating-origin translation of live pools, lighting,
    GPU alive-count indirect draw.
  - Decals ([decals](../rendering-decals.md)): normal and roughness response, which
    needs a material target the forward renderer lacks.
- Edge notes: consumes the `OpaqueEffects` stage and the effect passes from
  `render-round2`; refactors first: waits for `std-render`, `std-project-split`
  (effects are authored and extracted in the project crate) and `std-desktop-tooling`
  (desktop renderer adapters for atmosphere and decals).
- Acceptance checks (to refine when re-planned into one node per effect): per-effect
  GPU readback tests as in the existing `gpu_*` suites; no performance claim without a
  `std-perf` benchmark.

## Dependency graph

Derived from the node table; the table wins on any difference.

```mermaid
graph TD
  thread-affinity --> simd-baseline
  std-errors-core --> simd-baseline
  simd-baseline --> std-desktop-tooling
  simd-baseline --> std-errors-contract
  simd-baseline --> macos-signing
  render-pipelining --> std-errors-contract
  render-pipelining --> dlss-completion
  render-pipelining --> render-effects-followups
  std-foundations --> render-pipelining
  std-render --> render-pipelining
  std-desktop-tooling --> render-pipelining
  std-project-split --> render-pipelining
  thread-affinity --> render-pipelining
  pending-gate --> thread-affinity
  thread-affinity --> std-project-split
  thread-affinity --> std-desktop-tooling
  expansion-baseline --> advanced-engine
  advanced-engine --> parity-wave
  expansion-baseline --> world-suite
  parity-wave --> ai-gameplay-scripting
  parity-wave --> audio-anim-editor
  audio-anim-editor --> platform-services
  world-suite --> render-round2
  parity-wave --> render-round2
  world-suite --> pending-gate
  ai-gameplay-scripting --> pending-gate
  audio-anim-editor --> pending-gate
  platform-services --> pending-gate
  render-round2 --> pending-gate
  pending-gate --> engine-facade
  engine-facade --> ci-all-platforms
  ci-all-platforms --> platform-runtime
  platform-runtime --> packaging-release
  engine-facade --> steam-core
  steam-core --> steam-net-lobbies
  steam-core --> steam-input-workshop
  steam-net-lobbies --> steam-packaging
  steam-input-workshop --> steam-packaging
  packaging-release --> steam-packaging
  pending-gate --> runtime-perf
  advanced-engine --> acoustics-cathedral
  standards-batch-0 --> acoustics-cathedral
  acoustics-cathedral --> acoustics-sweep
  standards-batch-0 --> std-errors-core
  std-errors-core --> std-foundations
  std-errors-core --> std-project-split
  acoustics-cathedral --> std-project-split
  std-foundations --> std-render
  std-foundations --> std-desktop-tooling
  std-project-split --> std-desktop-tooling
  acoustics-cathedral --> std-desktop-tooling
  std-foundations --> std-simulation
  std-foundations --> std-audio
  acoustics-sweep --> std-audio
  std-foundations --> std-network-platform
  platform-closeout --> std-errors-contract
  std-foundations --> std-errors-contract
  std-render --> std-errors-contract
  std-desktop-tooling --> std-errors-contract
  std-simulation --> std-errors-contract
  std-audio --> std-errors-contract
  std-network-platform --> std-errors-contract
  std-project-split --> std-errors-contract
  std-render --> std-perf
  std-project-split --> std-perf
  steam-packaging --> platform-closeout
  packaging-release --> platform-closeout
  platform-closeout --> macos-signing
  pending-gate --> hw-verification
  steam-input-workshop --> hw-verification
  std-desktop-tooling --> editor-open-project
  std-project-split --> editor-open-project
  platform-services --> video-sprite-streams
  std-project-split --> video-sprite-streams
  std-render --> video-sprite-streams
  std-audio --> video-sprite-streams
  render-round2 --> dlss-completion
  std-render --> dlss-completion
  std-desktop-tooling --> dlss-completion
  std-network-platform --> dlss-completion
  dlss-completion --> dlss5-neural
  render-round2 --> render-lightmap-baker
  std-render --> render-lightmap-baker
  std-desktop-tooling --> render-lightmap-baker
  std-project-split --> render-lightmap-baker
  render-round2 --> render-effects-followups
  std-render --> render-effects-followups
  std-project-split --> render-effects-followups
  std-desktop-tooling --> render-effects-followups
  classDef done fill:#d4edda,stroke:#2e7d32
  classDef active fill:#fff3cd,stroke:#b8860b
  classDef blocked fill:#f8d7da,stroke:#b71c1c
  class acoustics-cathedral,standards-batch-0,expansion-baseline,advanced-engine,parity-wave,world-suite,ai-gameplay-scripting,audio-anim-editor,platform-services,render-round2,pending-gate,engine-facade,ci-all-platforms,platform-runtime,packaging-release,steam-core,steam-net-lobbies,steam-input-workshop,steam-packaging,runtime-perf,acoustics-sweep,platform-closeout,std-errors-core done
  class thread-affinity,std-foundations active
  class macos-signing,dlss5-neural blocked
```

Snapshot (non-authoritative, computed from the table on 2026-12-20 by
`docs/plans/check_roadmap.py`):

- Ready (pending, all dependencies done): `acoustics-sweep`, `hw-verification`,
  `platform-closeout`.
- In progress: `std-errors-core` (PR #19), `thread-affinity`.
- Critical path (longest chain of open nodes, 6): `std-errors-core` ->
  `std-foundations` -> `std-render` -> `render-pipelining` -> `dlss-completion` ->
  `dlss5-neural` (blocked).
