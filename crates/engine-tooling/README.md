# Engine tooling

The native compiler builds external Rust gameplay and engine crates together into
an executable generation. `CompileRequest.main_source` is native Rust supplied by
the engine runner; it calls the project's `gameplay::configure` function directly.
The game can use public Rust engine types, arbitrary components and render passes.
There is no shared-library Rust ABI, command-language interpreter, or serialized
gameplay interface. Native authored code has the user's normal process privileges.

## Native compiler

`NativeCompiler::compile` invokes the selected Cargo/rustc executables, captures
real Cargo JSON diagnostics, and returns a copied executable at a unique path.
Toolchain identity probes use owned process groups/jobs, bounded output capture,
cancellation, and a five-second deadline per executable. The compiler explicitly
resolves a generation Cargo.lock using Cargo metadata,
then builds with `--locked`. `NativeCompiler::check` runs `cargo check` on the
same generated graph for compile-only validation; it returns diagnostics, never
produces or replaces a generation, and removes its temporary workspace.

The SHA-256 generation fingerprint includes the resolved lock, dirty files from
every local Cargo package (including external path dependencies), compiler
identity, entry source, selected target/features/profile, build-relevant
environment (`RUSTFLAGS`, `RUSTC_WRAPPER`, `CC`, `CARGO_BUILD_*`,
`CARGO_PROFILE_*`, `CARGO_TARGET_*` except output directories, and similar) and
exactly the out-of-package configuration Cargo reads:

- Cargo runs from a neutral working directory, the selected toolchain's own
  directory (or Cargo home), using `--manifest-path`. `.cargo/config*` files above
  the game package, project or generated cache therefore never apply, and only
  config discovered from that directory and Cargo home is fingerprinted.
- A local package's workspace root manifest is an input only when the package
  inherits workspace fields (`x.workspace = true` or `package.workspace`).
  Unrelated ancestor `Cargo.toml`/`Cargo.lock` files do not affect identity.

Git revision alone is insufficient. Generated build/cache and `cmake-build-*`
directories are excluded. Source changes during compilation reject the candidate;
source symlinks are rejected rather than followed outside roots. The generated
manifest/lock/metadata remain beside a successful executable for diagnosis; a
failed or unresolvable candidate leaves no generation directory.

Cargo dependency output is cached in `<cache>/target`, or in
`CompileRequest.target_dir` to share it between projects. Generation binaries
remain separate so an old Windows process never locks the next candidate's
executable. Failed or cancelled compilation preserves the last successful
artifact. GenerationManager compiles and prepares a candidate behind a startup
barrier before stopping the previous process. No candidate gameplay runs before
clean old-generation teardown. Compile/readiness/cancellation failure preserves
the old process and artifact. Running games receive an owned
`ENGINE_GENERATION_STOP_FILE`; runtime adapters check it at phase boundaries to
allow normal ECS/audio/GPU teardown. After a bounded grace interval, shutdown
force-terminates the owned Windows job or Unix process group. A forced or failed
old shutdown prevents candidate activation. Native job ownership also terminates
Cargo's compiler/build-script descendants on cancellation, including descendants
that outlive Cargo, without process enumeration or shell kill helpers. A normal
reload restarts game state; this API makes no claim of in-memory state migration.

## `engine` command line

Every command except `mcp` prints exactly one JSON line on stdout:
`{"schema":1,"ok":bool,"command":"project validate","result":{...}}`. Failures put
`result.diagnostics` entries with `code`, `severity`, `file`, `path` and `message`
(Rust compiler errors also carry `rendered`; their codes are `rust.E0308` and so
on, with `path` as `line:column`). Human-readable diagnostics go to stderr. Exit
codes: 0 success, 1 project/validation/build failure, 2 invalid arguments (codes
`command.*`), 3 runtime or internal failure. `--format json` is accepted once.

The `engine` binary initialises `engine-log` at start-up: progress and warning
events (build start/finish with duration, generation reuse, packaging, MCP session
start/end) are `tracing` events written to stderr only, never stdout. Filter with
`ENGINE_LOG` (else `RUST_LOG`), for example `ENGINE_LOG=debug`; the default is INFO.
A logging initialisation failure prints a warning and the command continues.

| Command | Result |
| --- | --- |
| `project init <template-manifest> <new-dir>` | Copies a validated template (without generated output) into a new directory |
| `project validate <manifest> [--no-rust]` | Validates the manifest, every scene and content asset, then compile-only checks the Rust crate (`rust` is `null` for content-only projects) |
| `project assets <manifest>` | Writes the stable-ID, content-hashed `.derived/assets.json` index |
| `project shaders <manifest>` | Validates every WGSL shader without a GPU, then publishes content-hashed sources and `index.json` under `.derived/shaders` |
| `project lightmaps <manifest> [options]` | Bakes, checks (`--check`) or removes (`--clear`) the lightmaps of one scene; needs the default feature `lightmap`. Options, states and exit codes: [Baking lightmaps](../../docs/rendering-lightmaps.md) |
| `project unwrap-uv2 <manifest> <mesh-asset> --output-id <new-asset>` | Copies a mesh asset into a new asset with a generated second UV set; needs the default feature `lightmap`. See [Generate a second UV set](../../docs/rendering-lightmaps.md#generate-a-second-uv-set) |
| `project package <manifest> <destination> [--profile release\|dev] [--format dir\|zip\|tar.gz\|appimage\|app\|steam-depot] [--bundle-id reverse.dns] [--depot-id n]` | Builds a generation (release by default) and exports `runtime(.exe)`, `game/`, `licenses/`, `generation.json` and `run.cmd`/`run.sh` launchers that work from any working directory, as a directory (default) or a zip / tar.gz archive file, or a Linux AppImage file (Linux host with `appimagetool`; `ENGINE_APPIMAGETOOL`, optional `ENGINE_APPIMAGE_RUNTIME`), or a macOS `.app` bundle (`--format app`; macOS host, targets `aarch64-apple-darwin` and `x86_64-apple-darwin` installed; universal runtime joined with `lipo`, ad-hoc signed or signed with `ENGINE_MACOS_SIGN_IDENTITY`), or a SteamPipe depot directory (`--format steam-depot`; `content/<platform>/`, `scripts/*.vdf`, `README.txt`; needs a `steam` manifest block and tooling built with `--features steam`; `--depot-id` defaults to app id + 1). Steam builds of the tooling also stage Valve's `steam_api` library into every format (`ENGINE_STEAM_API_LIB`, then `STEAM_SDK_LOCATION`, then the pinned `steamworks-sys` source) |
| `scene inspect <scene> --project-root <dir>` | Validated scene document, entity count and revision |
| `run <manifest> [--headless] [--ticks N] [--input action:tick]... [--user-data dir] [--scene-override file] [--render-backend api]` | Compiles and runs the generation; forwards its `run` result. `--render-backend primary\|vulkan\|dx12\|metal\|gl\|all` picks the wgpu graphics API (overrides `ENGINE_RENDER_BACKEND`; headless runs ignore it) |
| `editor [<manifest>]` | Opens the native editor with the compiler-backed play host; without a manifest, its project launcher |
| `mcp <project-root>` | Read-only MCP over stdio (JSON-RPC, not the envelope above) |

Script assets require the project's Rust crate (`rust.manifest`, default
`Cargo.toml`); otherwise validate/run/package report `project.rust.missing`.
Package destinations are checked before compiling: they must be new and outside
authored source (generated `build/`, `dist/`, `release/` are allowed). CLI builds
keep the newest three generations per project cache, never removing one with a
live readiness file. `ENGINE_CARGO`/`ENGINE_RUSTC` select the toolchain,
`ENGINE_SOURCE_ROOT` the engine checkout and `ENGINE_NATIVE_TARGET_DIR` a shared
dependency target directory.

The compiled runtime's entry (`runtime_entry::run`) parses the same `run`
arguments, applies an editor scene snapshot if given, runs the desktop runner and
prints one `run` result. Configure errors are `runtime.failed`, panics are
`runtime.panic` (exit 3); undeclared injected input is `command.input.unknown`.
With no project argument (or a leading `--option`) it loads `game/project.json`
beside the executable, or `../Resources/game/project.json` inside a macOS
`.app`; `ENGINE_RESOLVE_ONLY=1` prints the resolved path and exits without a
window, GPU or Steam. See [desktop-packaging.md](../../docs/desktop-packaging.md).

## Editor play host

`play_host::NativePlayHost` implements `engine_editor::PlayHost`. `start` and
`reload` compile on a worker and prepare an isolated authored scene snapshot plus
generation-private user-data directory. `poll` reports `Compiling`, `Running`,
`Reloading`, `ReloadFailed { message }` or `Stopped { success, message }`. The old
game continues while a replacement compiles/reaches readiness. A rejected candidate
keeps a still-running game active with diagnostics; cancel reload joins and drops
only the candidate. Poll activation checks candidate liveness, gracefully stops the
old game, then starts the candidate once. This can wait for the bounded teardown
deadline. Failure after teardown begins is terminal. Runtime state is restarted
from the authored snapshot, never transferred between processes. If the old game
exits independently during preparation, its terminal status survives later polls,
cancellation, and rejected replacement. Stop/Drop cancel pending work and release
the active process; authored files and ordinary player saves remain separate.

Editor sessions do not automatically prune completed generation directories or
private ephemeral data. At an idle boundary after all builds/preparations stop,
tool hosts may explicitly call
`engine_tooling::artifacts::prune_generations(cache, current_generation, 3)`: it keeps
the supplied current generation, the newest two completed non-ready generations,
and every generation with a readiness file; incomplete generations and Cargo's
`target` directory are untouched. Existing `engine run <manifest>` and
`engine project package <manifest> <new-dir>` also apply this three-generation
policy after their builds; these commands execute/build/package projects rather
than being cleanup-only commands. Editor-private data inside a retired generation
is removed with that generation. This is an explicit cache policy, not automatic
bounded editor retention or a cross-process lease protocol. See
[Native hot reload](../../docs/editor-hot-reload.md).

## Lightmap publishing

`engine_tooling::lightmap` (default feature `lightmap`) writes a bake into a project, reports its
state and removes it. The design is in the
[decision record](../../docs/decisions/lightmap-baker.md), Decision 5.

- `run` is the whole bake: lock, checks, `collect`, `engine_lightmap::plan` and `bake`, `publish`.
  The command line and the MCP tool `lightmap_bake` both call it. `inspect` finds the state without a
  lock and without writing. `run` reads the cancel flag for the last time right before the publish.
- `lock` takes `.lightmap-bake.lock` in the project root. Hold it from before `collect` until after
  `publish` or `clear`.
- `publish` writes the maps to `assets/lightmaps/<scene key>/` and changes the `indirect`
  descriptor, the manifest (for a new asset only) and the scene. It edits these files as text, so
  all other values keep their digits, order and spaces. An error before `bake.json` is written puts
  every file back. If one cannot be put back, for example because the disk is full or an editor saved
  it meanwhile, the rest stays as it is: the project loads and the next bake or clear repairs it.
- `preflight` and `state` report `missing`, `fresh`, `stale`, `incomplete` or `supplied`. A publish
  or clear that was killed leaves `bake.pending.json` and the state `incomplete`; the project still
  loads, and the next bake or clear repairs it.
- `clear` restores the maps, bindings and camera references from before the first bake. It refuses
  when a former map is missing, or when another scene uses the asset that it would remove.
- `publish` and `clear` refuse with `lightmap.record` when another `indirect` asset uses a file that
  they would delete. That is a copy of the baked asset, or the baked asset after its ID was changed in
  the manifest. The error names the asset. Give it the old ID again, or remove the maps from the copy.
- They also refuse when the asset had other maps before the first bake and the manifest does not
  declare it any more, because those maps could not be restored. Declare it under the same ID again.
- Records are untrusted. A file is deleted only if it lies in the directory of the scene, is not a
  link, has the name of a map and has the recorded content; any other file stays, and
  `ToolWarning::FileNotDeleted` names it.

`unwrap_uv2` copies a mesh asset into a new one with a generated second UV set
([guide](../../docs/rendering-lightmaps.md#generate-a-second-uv-set)). It blocks, cannot be cancelled and can take
minutes, so only `project unwrap-uv2` calls it. The conditions for its dependency `uvunwrap` are in the decision
record, Decision 3.

An open editor does not notice a publish: reload the scene, or saving it writes the old bindings back.

## Tests

Run `cargo test -p engine-tooling` from the engine workspace. All tests are
headless. Compiler tests build actual external fixture crates, introduce compiler
errors, check ancestor config/workspace isolation, cancellation and
previous-generation retention. CLI tests check JSON results and error paths.
`runtime_pipeline` builds real engine generations (sharing
`target/native-generation-shared`; the first run compiles the full dependency
graph), runs them headless, exercises editor play, failure retention, runtime
failure reporting and package relocation through the launchers.
