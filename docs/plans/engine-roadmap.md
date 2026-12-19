# Engine roadmap

Last updated: 2026-12-20, against `origin/main` `bf2a9da` (branch heads checked:
`feat/acoustics-cathedral` `4c6c4e1`, `chore/standards-batch-0` `3a7aa45`, PR #15 open).
Plan owner: Claude root (single writer). This document replaces
`docs/pending-features-plan.md`, `docs/platform-and-steam-plan.md`,
`docs/advanced-engine-plan.md` and `docs/engine-expansion-plan.md`; their full text is in
Git history (last revision `bf2a9da`).

## Goals

Each goal is true or false; the named check decides it.

1. **Roadmap integrity.** The node table is acyclic, every Depends-on ID exists, every
   node has exactly one body and the Mermaid edges equal the table edges. Check:
   `python docs/plans/check_roadmap.py docs/plans/engine-roadmap.md` prints `OK`.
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
   with every library crate root carrying the deny attributes listed in
   [std-foundations](#node-std-foundations-standards-batch-3f-foundations-template), and
   `cargo tree -e normal -i anyhow --workspace` lists only `engine-tooling`,
   `engine-desktop` (runner) and example crates.
5. **Hardware-only checks recorded.** Node `hw-verification` is done: each listed device
   check has a dated pass, fail or not-available result in its feature doc. Check: the
   node outcome links each result.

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

- One implementer at a time on this repository (user rule recorded 2026-11-02 in the
  platform plan); parallel nodes in the graph are parallel only if the user lifts it.
- Each worktree builds in its own `target/` (user rule 2026-11-02); `docs/building.md`
  still recommends an SSD `CARGO_TARGET_DIR` per checkout, see open questions.
- CI runs on `push: main` and pull requests on GitHub-hosted Windows, Linux and macOS
  runners; CI-dependent nodes are accepted on their PR checks with the run id recorded.
- GPU, XR, audio-device and Steam live checks run on the Windows host (RTX 5080,
  Vulkan) with the user present; they are never inferred from headless tests.
- Windows formatting uses `bash scripts/ci/fmt-check.sh` (`cargo fmt --all` hits
  os error 206).

## Relevant paths

`crates/` (59 crates), `.github/workflows/{ci,release}.yml`, `scripts/ci/`,
`Cargo.toml` (workspace lints and dependencies), `deny.toml` (PR #15), `templates/game/`,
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
- Coding standards: `docs/coding-standards.md` (added by PR #15, not yet on `main`).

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
| acoustics-cathedral | in progress | advanced-engine | Claude root (implementer leaf, fix round) | `crates/engine-audio`, `crates/engine-acoustics`, `crates/engine-acoustics-gpu`, `crates/engine-project/src/acoustics*`, `crates/engine-mcp/tests/acoustics.rs`, `docs/acoustics.md`, `docs/spatial-audio-design.md` |
| acoustics-sweep | pending | acoustics-cathedral | unassigned | `crates/engine-acoustics/tests/sweep.rs`, `docs/acoustics.md` |
| standards-batch-0 | in progress | — | Claude root (PR #15) | `Cargo.toml`, `crates/*/Cargo.toml`, `deny.toml`, `.github/workflows/ci.yml`, `docs/coding-standards.md`, `docs/testing.md` |
| std-errors-core | pending | standards-batch-0 | unassigned (architect, then implementer; user approval) | `crates/engine-core/`, `Cargo.toml` (`thiserror`), `docs/coding-standards.md` (errors section) |
| std-foundations | pending | std-errors-core | unassigned | `crates/engine-{core,ecs,log,graph,material-graph,editor-graph,editor-settings,platform}`, `crates/engine`, `docs/coding-standards.md` (crate procedure section) |
| std-project-split | pending | std-errors-core | unassigned (architect, then lead) | `crates/engine-project/`, new split crates, `Cargo.toml` members |
| std-render | pending | std-foundations | unassigned | `crates/engine-render{,-pipeline,-rt,-wgpu,-post-effects,-hiz}`, `crates/engine-{world-render,ui-render,physics-render}` |
| std-desktop-tooling | pending | std-foundations, std-project-split | unassigned | `crates/engine-{desktop,editor,tooling,mcp}` |
| std-simulation | pending | std-foundations | unassigned | `crates/engine-{physics,xpbd,fluids,destruction,navigation,ai,gameplay,animation,pcg,terrain,foliage,water,tilemap,mesh-lod,ml,sequencer,script}` |
| std-audio | pending | std-foundations, acoustics-cathedral | unassigned | `crates/engine-{audio,acoustics,acoustics-gpu,voice-audio,video}` |
| std-network-platform | pending | std-foundations | unassigned | `crates/engine-{network,net-nat,net-predict,net-quic,net-replication,net-voice,online,steam,locale,text,assets,streaming,xr,dlss}` |
| std-perf | pending | std-render | unassigned | `benches/` in `crates/engine-render-pipeline`, `crates/engine-project`; `Cargo.toml` `[profile.release]` |
| platform-closeout | pending | steam-packaging, packaging-release | unassigned | `README.md`, `docs/platforms.md`, `docs/building.md`, `docs/steam.md`, `crates/engine-project/tests/physics_destruction.rs` |
| macos-signing | blocked (no Apple Developer ID account or signing secrets) | platform-closeout | user (account), then unassigned | `.github/workflows/release.yml`, `crates/engine-tooling/src/packaging/macos.rs`, `docs/desktop-packaging.md`, `docs/steam.md` |
| hw-verification | pending | pending-gate, steam-input-workshop | user (devices), root records | feature docs named in the node |
| editor-open-project | pending | — | unassigned (optional) | `crates/engine-editor/src/portable/`, `crates/engine-editor/src/lib.rs`, `crates/engine-tooling/src/cli/editor.rs`, `docs/editor.md`, `docs/portable-editor.md` |
| video-sprite-streams | pending | platform-services | unassigned (coarse) | area: `crates/engine-project/src/video.rs`, 2D sprite extraction, `docs/video.md` |
| dlss-completion | pending | render-round2 | unassigned (coarse) | area: `crates/engine-dlss`, `crates/engine-desktop/src/renderer/`, `crates/engine-render-rt` |
| dlss5-neural | blocked (no NVIDIA neural-rendering SDK or runtime access; user confirmed 2026-10-24) | dlss-completion | user (access) | area: `crates/engine-dlss` |
| render-lightmap-baker | pending | render-round2 | unassigned (coarse) | area: new baker crate or `crates/engine-tooling`, `docs/rendering-lights.md` |
| render-effects-followups | pending | render-round2 | unassigned (coarse) | area: `crates/engine-render-pipeline` (clouds, particles, decals), `docs/rendering-{clouds,particles,decals}.md` |

Rows marked coarse (and their "area:" paths) own no paths until re-planned: before one
starts, the plan owner splits it into detailed nodes here and adds same-path edges
against any open `std-*` node that touches the same crate.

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
  ([building](../building.md)). Stale local branches from this phase remain
  (see open questions).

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
  ticks where its comment says 7 s (carried into `platform-closeout`).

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
  publisher and the band contract this node widens.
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
- Handoff notes: branch head `4c6c4e1` is titled "WIP fix-r1": reword or squash before
  merge. The branch edits `crates/engine-acoustics/Cargo.toml` and
  `docs/spatial-audio-design.md`, which PR #15 and this roadmap commit also touch;
  expect small rebase conflicts.

## Node acoustics-sweep: measured listener sweep with FFT notch check

- Objective: prove end to end that propagation plus mixing produces the comb-filter
  notches geometry predicts while a listener moves through a room.
- Edge notes: consumes from `acoustics-cathedral` the 64-tap publisher, exact tap
  timing and the FFT helpers in `crates/engine-audio/tests/acoustic_util` (copy or
  move the needed helpers; do not depend on another crate's test module).
- Design (decided here):
  - Test file `crates/engine-acoustics/tests/sweep.rs` (engine-acoustics already
    depends on engine-audio). CPU backend, fixed RNG seed, `reflection_order` 1,
    diffraction off, air absorption off, reverb renderer off.
  - Room: one rigid floor plane (absorption 0 in all bands) under a static source at
    1.5 m height; the listener moves at 1.5 m height from 1 m to 8 m horizontal
    distance in 64 steps (one acoustic update per 512-frame block at 48 kHz).
  - Signal: deterministic white noise (seeded) through a `StereoPan` voice; render
    offline with `AudioEngine::offline`.
  - Prediction: path difference from the image source,
    `dt = (|S' - L| - |S - L|) / c` with c = 343 m/s; notches at `(2k + 1) / (2 dt)`.
  - Measurement: per listener position, a 4096-point FFT (Hann) averaged over the
    segment; find local minima of the magnitude spectrum below 4 kHz.
- Acceptance checks: `cargo test -p engine-acoustics --test sweep --locked` asserts,
  for at least 10 positions spread over the path, that the first three predicted
  notches each have a measured minimum within 2 bins (23.4 Hz) and at least 10 dB
  below the neighbouring peaks; that notch frequency rises monotonically with
  distance for k = 0; and that no block boundary shows a click (sample-to-sample
  difference above 4x the median for the run). `cargo clippy -p engine-acoustics
  --all-targets --locked -- -D warnings`. Record the measured notch table in
  [acoustics](../acoustics.md).
- Handoff notes: if the floor image source gains a band-dependent reflection loss, use
  the 1 kHz band gain in the notch-depth expectation rather than loosening the bins.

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
  `regex = "1"`), F11 stray untracked files in the user's main checkout (owner
  decision), F11 single module layout (rule recorded; migration happens on touch).
  The full test suite after the dependency bumps runs only in CI.

## Node std-errors-core: error strategy decision and engine-core migration (audit batch 1, F1)

- Objective: decide the error type per layer and migrate `engine-core` first.
- Edge notes: consumes from `standards-batch-0` the lint inheritance and the errors
  rule in `docs/coding-standards.md`.
- Decision to confirm (alternatives compared on: standards R6/D5/D9, game-code
  breakage, migration cost):
  - A (recommended): each library crate exposes a `thiserror` error enum;
    `engine_core::Error` is a typed error with a kind enum and a source chain;
    `engine_core::Result<T>` = `Result<T, engine_core::Error>`; `anyhow` stays only in
    `engine-tooling`, the `engine-desktop` runner and examples.
  - B: keep `pub use anyhow::{self, Result}` (no migration; fails R6 and D5). Rejected
    unless the user declines the breaking change.
  - C: one workspace-wide error enum. Rejected: couples every crate to every other
    crate's failure modes.
- Compatibility: breaking for game code that names `anyhow` through `engine_core`
  (`PlayHost` and `configure` return `engine_core::Result`). Migration: expand, add
  `engine_core::Error` with `From<anyhow::Error>` and keep the `anyhow` re-export with
  `#[deprecated]`; migrate, move callers crate by crate; contract, remove the re-export
  and the `From` impl at the next minor tag (v0.2.0). Needs user approval of the
  version boundary.
- Acceptance checks: decision recorded in `docs/coding-standards.md` (Errors section)
  with the rejected options; `rg -n "pub use anyhow" crates/engine-core` is empty after
  the contract step; `cargo test --workspace --locked`;
  `bash scripts/ci/check-template.sh`; `bash scripts/ci/check-desktop-examples.sh`;
  `cargo clippy --workspace --all-targets --locked -- -D warnings`.
- Handoff notes: per-crate error migration for other crates happens inside the
  `std-*` batch that owns each crate.

## Node std-foundations: standards batch 3f, foundations template

- Objective: bring `engine-core`, `engine-ecs`, `engine-log`, `engine-graph`,
  `engine-material-graph`, `engine-editor-graph`, `engine-editor-settings`,
  `engine-platform` and `engine` to the standard and write the per-crate procedure the
  other batches follow.
- Edge notes: consumes the error decision and migrated `engine-core` from
  `std-errors-core`.
- Procedure (the template): document every public item with `# Errors`/`# Panics`
  (F4); replace `unwrap`/`expect` outside tests or document the invariant on the line
  (F8); add `#[must_use]` to builders and handles, `#[non_exhaustive]` to growing
  public enums such as `Stage` and `AppState` (F7, breaking: ship with the v0.2.0
  boundary); add runnable doctests for entry types such as `EngineApp` (F10); split
  files over 800 lines and functions over 100 (F2); then add to the crate root
  `#![deny(missing_docs, clippy::missing_errors_doc, clippy::missing_panics_doc,
  clippy::unwrap_used, clippy::expect_used)]` with
  `#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]`.
  Crate-root attributes are used because a crate with `[lints] workspace = true`
  cannot add its own lint table.
- Acceptance checks: for each crate,
  `cargo clippy -p <crate> --all-targets --all-features --locked -- -D warnings` with
  the attributes in place, `cargo test -p <crate> --locked` including doctests;
  the procedure is a section of `docs/coding-standards.md` (only this node edits it).
- Handoff notes: later `std-*` nodes record their per-crate status in their outcome
  here, not in the standards doc, to avoid parallel edits of one file.

## Node std-project-split: engine-project decomposition (audit batch 2, F2c)

- Objective: decompose `engine-project` (223 files, 82,877 non-test lines, 45 `pub mod`,
  31 engine dependencies, 24 of the 66 oversize files) before any per-file splitting.
- Edge notes: consumes the error decision from `std-errors-core` (new crate
  boundaries get their own error enums).
- Decision to make first (architect, recorded in this node's handoff): A) split into
  crates along existing module groups (schema/document, runtime, ui_tree,
  simulation/physics, world services, gameplay, networking, render extraction) with
  `engine-project` kept as a re-exporting facade so downstream paths stay compatible;
  B) one crate with `pub(crate)` modules and enforced module boundaries; C) hybrid.
  Criteria: compile time, public surface, downstream breakage (facade, MCP, tooling,
  desktop), test layout.
- Acceptance checks: decision record with rejected options; after implementation,
  each resulting crate passes the `std-foundations` procedure checks;
  `cargo test --workspace --locked`; template and examples scripts pass.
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

- Objective: the procedure for `engine-desktop` (`renderer/mod.rs` 2228, `rt.rs` 1311,
  `runner.rs` 858; `super_resolve` parameters), `engine-editor` (F6 `// SAFETY:` in
  `native/messages.rs`, `smoke.rs`, `window.rs`), `engine-tooling`, `engine-mcp`
  (25 oversize `tools()` registries: justify as data tables or split per tool).
- Edge notes: consumes the procedure from `std-foundations`; consumes the final
  `engine-project` crate layout from `std-project-split` (these crates import it).
- Acceptance checks: per-crate checks; `cargo test -p engine-mcp --locked` tool-count
  fixtures unchanged unless intentionally updated; examples script passes.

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
- Edge notes: consumes the procedure from `std-foundations`; writes the same files as
  `acoustics-cathedral`, so it starts after that branch merges.
- Acceptance checks: per-crate checks; acoustics GPU parity suite as in
  `acoustics-cathedral`.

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

## Node std-perf: measured performance improvements (audit batch 4, F12, F5 profile)

- Objective: add benchmarks and an allocation counter, then make measured changes:
  per-frame view clone and `String` feature keys in `render_view_with_visibility`,
  `&Vec<T>` parameters, a release profile chosen by measurement, and the first
  performance numbers for Hi-Z culling.
- Edge notes: consumes the split render pipeline files from `std-render` (benchmarks
  target the post-split functions).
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
- Edge notes: consumes CI and release evidence from `packaging-release` (runs
  42462203751) and `steam-packaging` (main CI 42558066575, release 42558335188).
- Work: README "Prerequisites" (line 78) replaces "Linux and macOS builds and
  interactive execution remain unverified" with CI-verified build and test, naming the
  run and keeping interactive hardware execution as unverified; `docs/building.md`
  gains per-OS prerequisites (Linux packages as installed in `ci.yml`; macOS Xcode
  command-line tools); `docs/steam.md` intro drops "the Windows parts of S11" wording
  and its Roadmap section records the release run's Steam depot rows (read with
  `gh run view 42558335188 --json jobs`), leaving only signing (`macos-signing`) and
  manual SteamPipe upload; fix the `physics_destruction.rs` comment (550 ticks, not
  7 s).
- Acceptance checks: goal 2 grep; `gh run view 42558335188 --json jobs` shows the
  Steam rows the doc cites as green; every command added to `docs/building.md` was run
  on its OS (CI or locally) and noted in the outcome;
  `cargo test -p engine-project --test physics_destruction --locked`.
- Handoff notes: the replaced plan required its evidence (goal 1/3 run ids, live Steam
  results, P3 root cause) to be preserved before deletion; run ids and the P3 root
  cause are now in the done nodes above, and live Steam results are in
  [Steam](../steam.md#live-tests).

## Node macos-signing: Developer ID signing and notarisation

- Objective: sign the `.app` (plain and Steam variant) with a Developer ID, notarise
  and staple in `release.yml`, including the library-validation entitlement the
  Steam variant needs ([Steam](../steam.md#macos-signing-outcome)).
- Edge notes: consumes the finished Steam doc from `platform-closeout` (same file).
- Acceptance checks: a `workflow_dispatch` release run with the secrets passes
  `codesign --verify --deep --strict`, `spctl -a -vv` (accepted, Developer ID) and
  `xcrun stapler validate` for both variants.
- Handoff notes: wiring for the secrets exists from P8; blocked until the user has an
  Apple Developer account and adds the secrets.

## Node hw-verification: hardware-only and account checks

- Objective: run and record the checks no headless test can establish.
- Edge notes: consumes the features from `pending-gate` and the Workshop content roots
  from `steam-input-workshop`.
- Checks: OpenXR headset session ([XR](../xr.md)); microphone capture test
  (`engine-voice-audio`, ignored); audible output on a device ([audio streaming](../audio-streaming.md));
  HDR presentation on an HDR monitor ([HDR output](../rendering-hdr-output.md));
  interactive editor use and physical keyboard, controller and assistive devices
  ([portable editor](../portable-editor.md), [accessibility](../accessibility.md));
  DLSS Frame Generation on-screen pacing ([DLSS](../dlss.md)); live Workshop
  subscribe-install-load on App 480 with an item carrying `content.json`
  ([Steam](../steam.md)); interactive runs on real Linux and macOS machines.
- Acceptance checks: each item has a dated pass, fail or not-available line in the
  linked doc; the outcome lists them.

## Node editor-open-project: editor "Open Project" launcher (optional)

- Objective: `engine editor` with no argument opens a launcher instead of a usage
  error; `engine editor <manifest>` keeps working unchanged.
- Design: a small eframe launcher in `crates/engine-editor/src/portable/launcher.rs`
  with a recent-projects list and a manifest path field validated with the existing
  project loader; choosing a project calls the existing `portable::run` path on the
  same UI thread (or restarts the eframe app with the chosen manifest). Recent list:
  at most 10 canonical paths in `<user data base>/editor/recent.json`, written after a
  successful open; reuse `engine_project` `user_data_base` (currently `pub(crate)` in
  `persistence/mod.rs`, expose a public accessor). New API
  `engine_editor::run_launcher(host)`; CLI `editor` accepts zero or one argument.
  A native file dialog (`rfd`) is out unless the user approves the dependency.
- Acceptance checks: unit tests for recent-list bounds, de-duplication, missing-file
  pruning and invalid JSON; an egui harness test (as in the graph-editor tests) that
  types a manifest path and opens it; `engine editor` with no arguments no longer
  returns the usage error (CLI test in `engine-tooling`); docs updated in
  `docs/editor.md` and `docs/commands.md`.

## Node video-sprite-streams: video on 2D sprites (coarse)

- Objective: decoded video frames as 2D sprite textures, matching the existing 3D
  material texture-stream path.
- Edge notes: consumes the video player and texture-stream contract from
  `platform-services`.
- Acceptance checks (to refine when re-planned): a sprite bound to a video stream shows
  the decoded frame in a GPU readback test; seek/pause/EOF behave as for 3D streams.

## Node dlss-completion: DLSS Ray Reconstruction and FG presentation (coarse)

- Objective: the items in [DLSS](../dlss.md) "Remaining for renderer integration" plus
  Ray Reconstruction: presentation pacing (present thread or swapchain timing), an
  asynchronous lifetime instead of the per-frame wait, VSync/frame-limit interaction
  and Reflex, an FG-only context, `OutputReal`/UI-alpha/HDR/dynamic-resolution
  parameters, Linux FG runtime packaging, image-quality validation; RR fed by
  `engine-render-rt` noisy lighting with albedo, normal and roughness producers.
- Edge notes: consumes the temporal, HDR and RT pipeline seams from `render-round2`.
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
- Edge notes: consumes the lightmap consumption format from `render-round2`.
- Acceptance checks (to refine when re-planned): a baked scene renders within a stated
  error of a reference path trace; the compaction WGSL and instance layout stay
  consistent (Hi-Z residual risk).

## Node render-effects-followups: clouds, particles and decals follow-ups (coarse)

- Objective: open work listed in the feature docs: clouds (ground shadows, light
  shafts, sun transmittance, reduced-resolution march with temporal reprojection,
  weather, curl/erosion noise) per [clouds](../rendering-clouds.md); particles
  (scene-depth collisions, soft particles, textures, sorting, GPU alive-count indirect
  draw) per [particles](../rendering-particles.md); decal normal/roughness response,
  which needs a material target the forward renderer lacks, per
  [decals](../rendering-decals.md).
- Edge notes: consumes the `OpaqueEffects` stage and the effect passes from
  `render-round2`.
- Acceptance checks (to refine when re-planned): per-effect GPU readback tests as in
  the existing `gpu_*` suites.

## Open questions

Decisions only the user can make; nodes that depend on one say so.

1. Is the one-implementer-at-a-time rule still in force? It serialises every
   parallel branch of the graph.
2. Target directories: the 2026-11-02 rule says each worktree builds in its own
   `target/`, while [building](../building.md) recommends an SSD `CARGO_TARGET_DIR`
   per checkout. Which wins?
3. Approve a v0.2.0 breaking boundary for `std-errors-core` (removing
   `engine_core::anyhow`) and the `#[non_exhaustive]` additions in `std-foundations`?
4. Delete stale local branches whose work is on `main` or superseded:
   `codex/*`, `claude/parity-*`, `feat/codex-*`, `feat/render-r9-*`, `feat/p5`..`p9`,
   `ci/*`, `perf/extraction*`, `fix/flaky-macos-tests`, `feat/s11-steam-packaging`.
   Only `codex/ai-scripting` (`1d8467e`, superseded V0 WIP) and
   `claude/parity-platform-services-video` (`cc4e0b8`, integrated as `2bdf9bb`) have
   commits not patch-equal to `main`.
5. Audit F11: delete or ignore the untracked files `PACKAGE.txt`, `run.sh`, `runtime`
   (names end in U+F00D) and `generation.json` in the main checkout?
6. Coarse feature nodes (`dlss-completion`, `render-*`, `video-sprite-streams`) and the
   `std-*` refactors touch the same crates. Refactor first (features wait) or features
   first (refactors rebase)? The answer becomes edges when the coarse nodes are
   re-planned.
7. `editor-open-project`: allow the `rfd` native file-dialog dependency, or keep a
   path field only?

## Dependency graph

Derived from the node table; the table wins on any difference.

```mermaid
graph TD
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
  acoustics-cathedral --> acoustics-sweep
  standards-batch-0 --> std-errors-core
  std-errors-core --> std-foundations
  std-errors-core --> std-project-split
  std-foundations --> std-render
  std-foundations --> std-desktop-tooling
  std-project-split --> std-desktop-tooling
  std-foundations --> std-simulation
  std-foundations --> std-audio
  acoustics-cathedral --> std-audio
  std-foundations --> std-network-platform
  std-render --> std-perf
  steam-packaging --> platform-closeout
  packaging-release --> platform-closeout
  platform-closeout --> macos-signing
  pending-gate --> hw-verification
  steam-input-workshop --> hw-verification
  platform-services --> video-sprite-streams
  render-round2 --> dlss-completion
  dlss-completion --> dlss5-neural
  render-round2 --> render-lightmap-baker
  render-round2 --> render-effects-followups
  editor-open-project
  classDef done fill:#d4edda,stroke:#2e7d32
  classDef active fill:#fff3cd,stroke:#b8860b
  classDef blocked fill:#f8d7da,stroke:#b71c1c
  class expansion-baseline,advanced-engine,parity-wave,world-suite,ai-gameplay-scripting,audio-anim-editor,platform-services,render-round2,pending-gate,engine-facade,ci-all-platforms,platform-runtime,packaging-release,steam-core,steam-net-lobbies,steam-input-workshop,steam-packaging,runtime-perf done
  class acoustics-cathedral,standards-batch-0 active
  class macos-signing,dlss5-neural blocked
```

Snapshot (non-authoritative, computed from the table on 2026-12-20 by
`docs/plans/check_roadmap.py`):

- Ready (pending, all dependencies done): `dlss-completion`, `editor-open-project`,
  `hw-verification`, `platform-closeout`, `render-effects-followups`,
  `render-lightmap-baker`, `video-sprite-streams`.
- In progress: `acoustics-cathedral`, `standards-batch-0`.
- Critical path (longest chain of open nodes): `standards-batch-0` ->
  `std-errors-core` -> `std-foundations` -> `std-render` -> `std-perf` (5 nodes).
