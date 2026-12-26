# Testing and CI

## Local commands

Use the toolchain pinned in `rust-toolchain.toml`.

```text
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
cargo deny --locked check
bash scripts/ci/check-desktop-examples.sh
```

On Windows `cargo fmt --all` can fail with `os error 206` (command line too long);
`bash scripts/ci/fmt-check.sh` runs the same check one package at a time, as CI does.
The all-features clippy run builds `engine-voice-audio`, whose opus dependency needs
`cmake` on `PATH`. `cargo deny` needs `cargo install --locked cargo-deny`. See
[coding standards](coding-standards.md) for the lint, size and dependency rules.

The standalone example crates are separate Cargo workspace roots with local,
uncommitted lockfiles, so each is checked with `--manifest-path`:

```text
cargo test --manifest-path examples/first-project/Cargo.toml
cargo test --manifest-path examples/desktop-2d/Cargo.toml
cargo test --manifest-path examples/native-extension/Cargo.toml
cargo test --manifest-path examples/programmable-world/Cargo.toml
cargo test --manifest-path assets/scripts/moving_entity/Cargo.toml
python examples/desktop-2d/tools/validate_fixture.py
```

`check-desktop-examples.sh` compiles all targets of `desktop-2d`, `first-project`
and `native-extension`, plus `programmable-world` with its `desktop` feature. It
uses `target/desktop-examples` to reuse dependencies unless `CARGO_TARGET_DIR` is
set. Linux and macOS CI run the same script after workspace tests. This checks
native entry-point compilation without opening a window or device.

`programmable-world` uses its default GPU-free configuration in CI. Its integration
test drives ordinary runtime ticks and checks HUD callbacks, typed score changes,
physics contacts, animation events, navigation arrival and combined 3D/HUD frame
extraction. This does not establish GPU pixels or interactive window behavior.
The optional window path can be compiled and run separately:

```text
cargo check --manifest-path examples/programmable-world/Cargo.toml --features desktop
cargo run --manifest-path examples/programmable-world/Cargo.toml --features desktop -- --window
```

Some tests build real external Rust crates through Cargo (`engine-tooling`,
`examples/first-project` fixtures). They need network access or a populated Cargo
registry cache on the first run and can take minutes. Run them without
`RUSTFLAGS=-D warnings`: the spawned builds inherit it, and fixtures that
intentionally contain warnings then fail to compile.

Cost of unrelated entities is measured, not only argued. In release,

```text
cargo test -p engine-project --release --test runtime -- runtime_entity_walk:: --nocapture --test-threads=1
```

spawns 200,000 entities with no engine component (and again with an unmoving `Transform`)
into a running project and prints what they add to `Runtime::tick` and
`extract_scene_frame`; each must stay within 1 ms (best of 80 samples). In a debug build
(the ordinary `cargo test`) the test uses a tenth of the entities and gates nothing.

Likewise the cost of mesh geometry under a 3D camera:

```text
cargo test -p engine-project --release --test runtime -- runtime_mesh_extraction:: --nocapture --test-threads=1
```

extracts 100 `GeometryOverride` meshes of 200 and of 20,000 vertices each; in release one
`extract_scene_frame` must stay within 2 ms and the large meshes may add at most 1 ms to it
(best of 60 samples). It also checks that the frame holds the same `Arc<Mesh>`, with no
second 2D draw of the mesh, and that a mesh under a 2D camera still draws through the 2D
path. The same test file covers culling before copying: meshes outside the camera's frustum
are not copied and the visible frame is identical to the unculled one, an outside mesh that
casts a shadow into the view stays, and a mesh with a custom shader is never rejected. It
prints the count of every stage (total, not drawn by 3D, outside frustum, kept for shadow,
drawn). A debug build gates no time.

The dirty-copy rule of the retained mesh records has its own file:

```text
cargo test -p engine-project --release --test runtime -- runtime_retained_extraction:: --nocapture --test-threads=1
```

A static scene's second extraction copies no record, moving one entity copies one, moving a
parent copies its children, despawn and component removal drop records, changes made while no
frame was extracted are not lost, a failed extraction is looked at again, and over random edit
sequences (with and without culling, some frames skipped) the incremental frame equals the one
rebuilt from scratch. The last test prints changed, copied, retained, outside-frustum and drawn
counts of a 5,000-mesh static scene and, in release, requires it to cost a third of a rebuild.

### Render benchmarks

The render benchmarks use [divan](https://docs.rs/divan) and need a real GPU adapter.
They gate nothing and CI only compiles them.

```text
cargo bench -p engine-render-pipeline --bench frame
cargo bench -p engine-render-hiz --bench hiz
```

`divan::AllocProfiler` is the global allocator of both, so every case also prints the
allocations, reallocations and frees of the benchmark thread. One sample is one frame (or
one Hi-Z encode), which makes those figures per frame. Allocations on other threads are
not counted. `record*` cases time CPU work only, after the GPU has finished the previous
frame; `complete_*` and `cull_*` cases include the wait for the GPU. A case name after
`--` filters, for example `-- record_meshes`. To claim a gain, compare both revisions on
the same machine and report the median and the allocation count.

### Extraction benchmark

`Runtime::extract_scene_frame` needs no GPU. Run the first command to exercise all
fixtures once, then the second to measure them. Timings have no pass threshold.

```text
cargo test -p engine-project --bench extraction --locked -- --test
cargo bench -p engine-project --bench extraction --locked
```

Every case runs at 256, 4096 and 16384 entities, one sample is one extraction, and the
allocation figures are those of the extracting thread. Half of the meshes in the `extract_*`
mesh scenes are outside the camera's view.

- `extract_static`: nothing changed since the previous frame.
- `extract_moving`: one mesh in 16 moved, before the timer starts.
- `extract_from_scratch`: every retained mesh record is rebuilt.
- `extract_sprites`: a 2D scene of sprites, which retains no records.

The `bench` profile inherits `release`, so `CARGO_PROFILE_RELEASE_LTO` and
`CARGO_PROFILE_RELEASE_CODEGEN_UNITS` try another release profile without an edit to
`Cargo.toml`. Cargo ignores `panic` for benchmarks: `CARGO_PROFILE_RELEASE_PANIC` changes
the built binaries only.

#### Release profile decision

The workspace keeps Cargo's release defaults (`lto = false`, 16 codegen units and
`panic = "unwind"`). The [EngineApp lifecycle test](../crates/engine-core/tests/lifecycle.rs)
requires a panicking system to unwind to its caller. Aborting would bypass that recovery.

The [comparison job](https://github.com/Densetsu152637/Rust-Game-Engine/actions/runs/51894836148/job/160444465469)
for `938839d2` ran on one Ubuntu 24.04 runner with an AMD EPYC 9V74 and rustc 1.99.1
(x86-64-v3). The [workflow](../.github/workflows/extraction-profile.yml) runs manually
or on train pull requests changing the workflow, [script](../scripts/ci/extraction-profile.sh)
or benchmark. It checks the fixtures first, then runs these profiles in order. Each
uses a fresh target directory after fetching dependencies. Each build time is a
single observation of `cargo build --release -p engine-tooling --locked`. Runner load
and warm filesystem caches could affect the order, so these times cannot establish a
build speed improvement.

| Profile | LTO | Codegen units | Build (s) | `engine` bytes |
| --- | --- | ---: | ---: | ---: |
| Defaults | false | 16 | 612.855 | 116004040 |
| Thin LTO | thin | 16 | 555.410 | 113871272 |
| Single unit | false | 1 | 573.475 | 92824432 |

Each cell below gives **microseconds per extraction** as the median of five Divan
run medians, followed by their minimum and maximum. Each run measured 200 frames per
case. The table includes all 180 run medians in the calculation (12 cases × 5 runs ×
3 profiles). Convert milliseconds to microseconds before sorting each group of five.

| Case | Entities | Defaults | Thin LTO | Single unit |
| --- | ---: | ---: | ---: | ---: |
| from scratch | 256 | 174.3 (173.8–183.8) | 179.9 (174.5–206.6) | 169.9 (165.8–205.1) |
| from scratch | 4096 | 2606 (2549–2646) | 2575 (2563–2673) | 2475 (2424–2516) |
| from scratch | 16384 | 11890 (11180–12150) | 11030 (10600–12160) | 10500 (10120–10680) |
| moving | 256 | 95.77 (94.97–97.7) | 95.13 (94.8–95.36) | 90.05 (89.45–90.62) |
| moving | 4096 | 1352 (1344–1369) | 1345 (1336–1350) | 1289 (1272–1354) |
| moving | 16384 | 5888 (5575–5959) | 5509 (5473–5651) | 5304 (5265–5372) |
| sprites | 256 | 495.9 (492.4–500.7) | 501.8 (495.3–589.8) | 616.1 (611–618.4) |
| sprites | 4096 | 8726 (8519–8763) | 8647 (8497–8744) | 10360 (10330–10410) |
| sprites | 16384 | 38440 (36890–38920) | 37040 (36320–37140) | 44040 (43940–44250) |
| static | 256 | 86.27 (85.53–90.64) | 85.04 (84.55–86.4) | 81.18 (80.67–81.8) |
| static | 4096 | 1239 (1231–1293) | 1231 (1227–1254) | 1191 (1178–1220) |
| static | 16384 | 5307 (5115–5607) | 5086 (4998–5225) | 4865 (4782–5113) |

Thin LTO reduced the CLI size by 1.84%. Its median was lower in 10 of 12 cases.
At 16,384 entities, medians fell by 7.23% for full rebuilds, 6.44% for moving
meshes, 3.64% for sprites and 4.16% for static meshes. All 12 ranges overlapped
the corresponding default ranges. A single runner and fixed profile order leave
too much uncertainty to claim a repeatable gain.

A single codegen unit produced a 19.98% smaller CLI and lower mesh medians, but
sprite extraction took 24.24%, 18.73% and 14.57% longer at the three increasing
sizes. None of those sprite ranges overlapped the defaults. The engine rebuilds
and sorts sprite draws every frame, so 2D scenes would pay that cost repeatedly.
Keeping the defaults avoids trading 2D frame time for a smaller executable.

## What the tests establish

Ordinary tests are headless: they use temporary directories, injected input and the
offline audio mixer, and create no window, GPU device or audio device. They cover
the core scheduling and lifecycle contracts, project and scene validation, runtime
behavior, persistence failure paths, the MCP transcript contract, the editor
controller and the compiler pipeline. Test names describe the behavior under test;
list them with `cargo test --workspace -- --list`. Multiplayer tests own ephemeral
loopback sockets and exercise real bounded transport behavior; they need no
external service. Portable editor interaction tests can drive egui without opening
a window, which does not establish physical mouse/keyboard or window behavior.

Focused feature commands include:

```text
cargo test -p engine-assets -p engine-physics -p engine-animation -p engine-navigation -p engine-network -p engine-platform --locked
cargo test -p engine-core --test profiling --locked
cargo test -p engine-project --test gameplay --test network --test ui --locked -- meta:: networking:: game_ui::
cargo test -p engine-desktop --test scene3d --locked
```

The integration tests of `engine-project` are one binary per area
(`crates/engine-project/tests/<area>/main.rs`: `ai`, `animation`, `behaviour`, `gameplay`,
`media`, `network`, `physics`, `rendering`, `runtime`, `ui` and `world`), with one module per
subject. Select a subject by its module name after `--`, as above. A new subject is a new file
in its area plus a `mod` line in that `main.rs`. Two files stay binaries of their own:
`public_paths.rs`, a compile check of the public item paths, and `runtime_split_tick.rs`,
which starts a runtime with a reserved render thread and so changes how the process-global
task pools are sized. A test that changes process-wide state (environment variables, the
current directory, the task pools, a panic hook) belongs in a binary of its own.

These cover import/resource limits, real rigid-body simulation, joints, animation
poses/deformation, bounded paths, replication authority, capability errors,
measured CPU profiling, authored metadata/events, game UI and scene-render
contracts. Native library tests and host integration tests are distinct; domain
docs describe the runtime adapter checks and unsupported feature subsets.

Tests that need real hardware or an interactive desktop are marked `#[ignore]` and
are never run by ordinary `cargo test`, so they must be run and reported separately:

| Command | Needs | Establishes |
| --- | --- | --- |
| `cargo test -p engine-desktop --test gpu_pixels -- --ignored --nocapture` | GPU adapter | Real offscreen pixels for sprites, fonts, clipping, ordering, resizing and a custom WGSL pass |
| `cargo test -p engine-desktop --test scene3d -- --ignored --nocapture` | GPU adapter | Real depth, clipping, directional lighting and custom material/WGSL pixels |
| `cargo test -p engine-render-pipeline --test gpu_lights -- --ignored --test-threads=1 --nocapture` | GPU adapter | Light falloff, spot cones, area lights versus integration, 1024-light clustering versus all lights, cascades, cube/spot shadows, PCSS and atlas overflow, with measured values |
| `cargo test --manifest-path examples/native-extension/Cargo.toml external_custom_pass_verifies_real_offscreen_pixels -- --ignored --nocapture` | GPU adapter | An external crate's custom render pass draws and updates real pixels |
| `cargo test -p engine-audio native_device_opens_submits_pcm_and_closes -- --ignored --nocapture` | Audio output device | Native device open, callback progress, PCM consumption and shutdown (not audibility) |
| `cargo test -p engine-editor real_native_controls_smoke_closes_without_saving -- --ignored --nocapture` | Interactive Windows desktop | Retained legacy Win32 controls; does not validate the portable editor shell |
| `cargo run -p engine-tooling -- editor <manifest>` | Window and GPU | Portable editor hierarchy, viewport, selection/drag, save/undo, dirty-close and isolated play checked interactively |
| `cargo run -p engine-desktop --example desktop_smoke` | Window, GPU | A visible desktop run; set `ENGINE_PIPELINED=1` to run it with the render thread |

A missing adapter or device makes these fail rather than substitute a mock. Subjective
audio, visual quality, physical gamepad and window interaction remain manual checks.

Windows compilation and real 3D readback tests have been exercised locally using
an NVIDIA GeForce RTX 5080 through Vulkan. That evidence covers the tested GPU
path, not all drivers/backends or portable-editor physical interaction. The baseline
[CI run for `dbfef40`](https://github.com/Densetsu152637/Rust-Game-Engine/actions/runs/40060400676)
passed Linux workspace tests. macOS compiled but failed 125 persistence tests
because its system `/var` alias was rejected. The fix resolves only verified
macOS system aliases and has explicit save/settings regression coverage; main
[CI run 42558066575](https://github.com/Densetsu152637/Rust-Game-Engine/actions/runs/42558066575)
(`69903367912e`) passed the Linux and macOS workspace tests. Interactive Linux/macOS
runs remain unverified here. Record the revision,
device/backend, command and result for new platform checks rather than treating
the existence of a CI job as a passed run.

## Continuous integration

`.github/workflows/ci.yml` runs on pull requests and pushes to `main` (pull requests
whose base is a `train/*` branch run a subset, see [release trains](#release-trains)),
with
`contents: read` by default, concurrency cancellation for superseded pull request
runs, pinned action SHAs and the toolchain installed from `rust-toolchain.toml` by
`scripts/ci/install-toolchain.sh`. Jobs:

| Job | Runner | What it runs | Runs on `train/*` pull requests |
| --- | --- | --- | --- |
| Format and Clippy | `windows-latest` | `cargo fmt --check` for the workspace and each example crate, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and clippy for each example crate, the game template check and the Steam-feature steps | Partly: fmt, workspace clippy and the x86-64-v3 baseline guard only |
| Workspace check (Linux) | `ubuntu-latest` | `cargo check --workspace --all-targets --locked` with warnings denied, the x86-64-v3 baseline guard under the same `RUSTFLAGS`, and `scripts/ci/check-anyhow-reexport.sh` (self-test, then crates, templates, examples, README and docs) against the removed anyhow re-export | Yes (fast feedback) |
| Workspace tests | `windows-latest` | `cargo test --workspace --locked`, `engine project validate` of the data-only `examples/pbr-shadows` project (its renderer example is built by the workspace tests) and a passed-test count | No (skipped) |
| Example tests | `windows-latest`, one job per example | `cargo test --manifest-path` for `desktop-2d`, `first-project`, `native-extension`, `programmable-world` (default features) and `assets/scripts/moving_entity` (plus the desktop-2d fixture validator) and a passed-test count | No (skipped) |
| Test count gate | `ubuntu-latest` | Collects the passed-test counts of the three workspace test jobs and the example jobs; fails when any OS is below its own minimum or the total is below the overall minimum | No (skipped) |
| Workspace tests (Linux) | `ubuntu-latest` | `cargo test --workspace --locked`, standalone desktop entry-point checks and a package smoke test (`project package --format tar.gz`, extraction with `tar`, `runtime --headless --ticks 3` with no project argument and `run.sh --headless --ticks 3`) after installing ALSA, udev and window-system development packages, then `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | No (skipped) |
| Workspace tests (macOS) | `macos-latest` | `cargo test --workspace --locked` and standalone desktop entry-point checks; hardware-dependent tests remain ignored | No (skipped) |
| AppImage (Linux) | `ubuntu-22.04` | Downloads `appimagetool` 1.9.1 and the type2 runtime 20251108 (via `scripts/package/fetch-appimagetool.sh`, each checked with `sha256sum -c`), packages `examples/first-project` with `--format appimage --profile dev`, runs the file with `--appimage-extract-and-run --headless --ticks 3`, extracts it, checks `AppRun` is executable and validates the `.desktop` file, then starts the extracted `AppRun` from a read-only tree with `APPDIR` unset. Not part of the test-count gate; uploads nothing | No (skipped) |
| App bundle (macOS) | `macos-26` | Adds both Apple Rust targets, packages `examples/first-project` with `--format app --profile dev`, then runs `plutil -lint` on `Info.plist`, checks `lipo -archs` lists `x86_64` and `arm64`, runs `ENGINE_RESOLVE_ONLY=1` on the bundle runtime, a headless `--ticks 3` launch with no project argument and `codesign --verify --deep --strict`; with Rosetta installed the x86_64 slice runs under `arch -x86_64` when the translated CPU meets the x86-64-v3 baseline, and otherwise must refuse with the start-up check's message. Not part of the test-count gate; uploads nothing | No (skipped) |
| Portable library compile (WebAssembly) | `ubuntu-latest` | `cargo check --locked --target wasm32-unknown-unknown -p engine-core -p engine-ecs -p engine-render -p engine-platform`; compilation only, no browser host | Yes (fast feedback) |
| Supply chain (cargo-deny) | `ubuntu-latest` | `cargo deny --locked check` against `deny.toml`: RustSec advisories (vulnerable, unmaintained, unsound and yanked crates), allowed licences, wildcard bans and crates.io as the only source. A new advisory can fail it on an unchanged tree | Yes (fast feedback) |

### Release trains

Node pull requests into `main` would each run the whole expensive set, so CI was
repeated for every node. A release train batches them. A node pull request targets a
train branch named `train/<version>` (for example `train/v0.2.0`); a train holds up
to 32 node pull requests and leaves when it is full or when a new `0.x.y` increment
can be made. The train's own pull request into `main` is the one place the expensive
set runs for those changes.

- A pull request whose base starts with `train/` runs only the fast-feedback jobs: Format and
  Clippy, the Linux workspace check, the portable WebAssembly compile and supply-chain.
  These are not free: node pull requests still compile the workspace on every push.
- Format and Clippy is split by step for those pull requests:
  - Run: `cargo fmt --check` for the workspace and each example crate,
    `cargo clippy --workspace --all-targets` and the x86-64-v3 baseline guard.
  - Skipped: clippy for the standalone example crates, the game template check, the
    Steam-feature clippy, build and facade check, and the check that default features
    exclude steamworks. A compile error or lint that only these reach appears first on
    the train pull request.
  The expensive jobs (both Windows and Linux/macOS workspace tests, example tests, the
  test-count gate, the AppImage job and the macOS app bundle) are skipped for it. A
  skipped job counts as passed for required checks, so the skipped jobs do not block
  a node pull request; the expensive coverage arrives with the train.
- The pull request from `train/<version>` into `main` runs the full workflow, exactly
  as any pull request to `main`. Its result is the gate for merging the train, so
  merge it only once that run is green.
- Pushes to `main` run the full workflow unless CI verifies the exact train
  merge described below. Pushes to `train/*` branches do not start CI by themselves.
- The test-count gate runs only with the jobs it needs. When they are skipped it is
  skipped too, not failed.

**Reusing a full train run.** Resolve CI coverage records the checked-out Git
tree, including workflow files, lockfiles and toolchain pins. On a same-repository
train PR to main, a final proof job depends on all CI jobs and names the PR number
and tested tree. It has no token permissions.

On the initial push to main, the coverage job uses read-only Actions and pull
request permissions. [The guard](../scripts/ci/train_coverage.py) requires one
merged train PR matching the push commit and previous main tip. It checks the
latest matching `ci.yml` pull request run for the same repository, branch and
head SHA. The run and all its jobs must have succeeded, including the proof
for that PR and the pushed tree. No PR description, log or artifact is used.

A match skips only the expensive jobs and slow lint steps. Workspace lint,
Linux workspace checks, WebAssembly compilation and a fresh supply-chain
check still run. Direct pushes, changed trees, reruns, missing records and API
errors retain full coverage. Only full main runs save the lint cache. To force
a new full check, rerun all jobs on the main push.

When adding an expensive job, copy the existing scope condition and add the
job to `train-proof.needs`. The Linux workspace check runs the coverage
decision tests against synthetic GitHub records.

The package smoke steps of the Linux, AppImage and macOS bundle jobs call
`scripts/package/smoke-archive.sh`, `smoke-appimage.sh` and `smoke-app.sh`, which
`.github/workflows/release.yml` also runs on its release artifacts (see
[desktop packaging](desktop-packaging.md#release-workflow)). That workflow also runs on
pull requests that change it, `scripts/package/**`, the packaging code
(`crates/engine-tooling/src/packaging.rs` and `packaging/**`) or the Steam packaging
inputs (`crates/engine-steam/src/redistributable.rs`, `crates/engine-steam/build.rs` and
`crates/engine-tooling/build.rs`). Its path-triggered pull-request run is skipped for
pull requests into `train/*`: its prepare job carries the same condition, and every
packaging job needs prepare, so none of them run there.

`scripts/ci/test-count.sh` parses libtest `test result:` lines (ANSI colour is
stripped); tests that are ignored or filtered out never count as passed. The overall
minimum is the `MINIMUM_PASSED_TESTS` environment value in the workflow, and each OS
also has its own (`MINIMUM_PASSED_TESTS_WINDOWS`, `_LINUX`, `_MACOS`), so one platform
cannot fall behind while the sum still passes. The gate names each OS count file
explicitly, so a missing count fails the gate; each example count file has its own
minimum there too, and a new example must be added to that list. To recalibrate a
minimum, take the passed counts of a green `main` run and set the value about 1%
below them; lower a minimum only when tests are legitimately removed, and raise it
when tests are added. Warnings are denied
by the lint job (`RUSTFLAGS=-D warnings` and clippy `-D warnings` over every target).
The example test jobs also build with `RUSTFLAGS=-D warnings`. The Windows
workspace test job does not set it: `engine-tooling` tests build real crates through
Cargo, which inherit it as part of the generation's build configuration, and their
fixtures deliberately contain warnings. The Linux/macOS test jobs do not deny
warnings either, so platform-specific warnings do not block portability checks.

Notes and limits:

- `--locked` requires a committed, current `Cargo.lock`; CI fails on a stale
  lockfile. The example crates have no committed lockfile, so their dependencies
  resolve fresh in CI.
- The portable egui/eframe editor has native Windows/Linux/macOS code paths.
  Ordinary CI exercises its controller and headless logic; it does not open the
  interactive editor. Legacy Win32 controls and smoke tests remain `cfg(windows)`.
- Hosted runners have no GPU or audio device, so the ignored tests above are not run
  in CI. Their evidence has to come from a developer machine or a self-hosted runner.
- The portable WebAssembly compile command has passed locally for core, ECS,
  backend-neutral render and platform libraries. There is no browser host or
  browser runtime test. `cargo check` does not establish working filesystem,
  clock, thread, input or device services in WebAssembly.
- Actionlint validates the workflow statically. Local act job enumeration works;
  on this Windows host, Docker access requires execution outside the sandbox.
  Act's Linux container does not reproduce native macOS or Windows runners.
  Hosted execution, cache behavior, permissions and cancellation remain separate
  checks until the respective workflow runs pass.
