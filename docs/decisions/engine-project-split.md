# Decision: engine-project decomposition (project split)

Status: accepted for planning (node `std-project-split-decision`), 2026-12-20, measured
on `main` `d873830`; the error strategy in Decision phase 3 is a deviation from
`std-errors-core`, accepted by root (plan owner) on 2026-12-21. Carried out by the
`std-project-split-*` area nodes proposed in the [appendix](#appendix-area-nodes-for-std-project-split); the target layout is in
[Architecture: engine-project crate layout](../architecture.md#engine-project-crate-layout).

## Context

`crates/engine-project` is the authored-project layer: schema and catalog, the
`Runtime` adapter over `EngineApp`, scene documents, game UI, simulation, world
services, gameplay, networking and CPU render extraction. Measured with `wc -l`, `rg`
and the import scan below:

- `src`: 225 files, 84,448 lines, 44 public modules (`ml` is `cfg`-gated) and one
  private (`walk`), 33 engine dependencies, 25 non-test files over the 800-line limit.
- `tests`: 80 integration-test files plus `tests/behaviour/` (81 test binaries),
  45,934 lines, 1,683 `#[test]` functions; `src` has 66 more.
- The module graph is cyclic at three hubs, so no module group can leave the crate by a
  plain move:
  - `runtime` imports 36 sibling modules (it assembles everything, as a top layer
    should);
  - `schema` imports 23: `Project::load` and `Project::validate_scene` call the
    `validate_scene` functions of 14 areas and the asset loaders of `indirect`,
    `model_import`, `simulation`, `world::pcg`, `world::streaming`, `acoustics` and
    `graphs`;
  - `catalog` imports 15: built-in descriptors and `validate_component` of every
    area;
  - in the other direction the areas import the runtime kernel: `ProjectResource`,
    `RuntimeLog`, `AuthoredId`, `EntityLookup` and `OwnedBy` (all in the 59-line
    `runtime/resources.rs`), `runtime::spawn` (`world/pcg/generate.rs:164`,
    `world/streaming/partition/load.rs:217`), the frame types `Draw`, `DrawSpace` and
    `DrawState` (`ui_tree/render.rs:11`, `ui_tree/world_panel.rs:19`),
    `services::find_entity` (50 uses), `walk`, `transforms`,
    `catalog::register_component` and `events::emit_event(s)`.
- Edges to `Runtime` itself, which stays in the top crate, so an area crate below it
  cannot name it. The type-and-path `Runtime` scan of Decision phase 1 finds four area
  files, `networking/mod.rs`, `networking/settings.rs`,
  `simulation/physics/request.rs` and `world/water/request.rs`, and no others, plus one
  core file, `scheduled_events.rs` (core-to-top edges below). A plain `\bRuntime\b` match is
  not usable: it also hits error strings (`catalog.rs:327`, `:450`,
  `simulation/skinning.rs:157`, `:249`, `:252`) and the enum variant `PcgMode::Runtime`
  (`world/pcg/component.rs:21`, `:54`, `world/pcg/generate.rs:93`, `:96`). The edges:
  - `networking/mod.rs`: the public `attach_server`, `attach_client`,
    `attach_endpoint_server` and `attach_endpoint_client` take `&mut Runtime`, and the
    private `collect_templates`, `check_attachable`, `attach` and `attach_lane` read
    `Runtime::active_scene`, `running` and `app`/`app_mut`; `networking/settings.rs` has
    the public associated function `NetworkSettings::from_runtime(&Runtime)`. Only
    `ep/tests/networking.rs` and `networking_delta.rs` call them.
  - `simulation/physics/request.rs`: the public `query_scene` and `debug_scene` (used by
    `engine-mcp/src/tools/physics.rs`) build a headless `Runtime::new` in the private
    `simulate`; `run_query` and `summarize`, which read only the `World`, do not.
  - `world/water/request.rs`: the public `sample_scene` (used by
    `engine-mcp/src/tools/water.rs`) builds a `Runtime::new`, ticks it, then reads the
    `World`.
- Core-to-area edge: `services::prepare_scene` (`services.rs:140`), which goes to the
  core, calls `networking::is_attached` to refuse a scene change while a session is
  attached. Its callers are `Runtime::prepare_transition` (`runtime/scene.rs:123`)
  in the top crate and the public `services::request_scene` (`services.rs:218`), which
  scripts call; `ep/tests/networking.rs` checks that both refuse with an attached
  session (`runtime.scene.network_attached`). The same function also reads the
  `ScriptRegistry` resource (next bullet).
- Core-to-top edges (a `crate::runtime`, `crate::<top module>` and type-and-path
  `Runtime` scan of every core file; the kernel items are the core row of the
  target-crate table):
  - `services` -> `runtime::ScriptRegistry` (`services.rs:5-6`, read in
    `prepare_scene` at `:195`). `ScriptRegistry`, `ScriptFactory` and `NativeScript`
    (`runtime/scripts.rs:55-78`) and the public `register_script` and `spawn_owned`,
    which use only them, `OwnedBy` and `engine_core::EngineApp`, share the file with the
    top crate's `ActiveScript`, `invoke_owned`, `despawn_owned`, `destroy_script` and
    `impl Runtime` (`:13-52`, `:101-193`). seams-kernel moves the five kernel items to
    a kernel-only file.
  - `rendering3d` -> `runtime::RenderFrame` (`rendering3d.rs:5`, a field of
    `SceneRenderFrame` at `:1566`). `RenderFrame` and the types `Draw` holds
    (`DrawSpace`, `DrawState`, `BlendMode`, `DrawMotion` and `snap_to_pixels`,
    `runtime/render.rs:1-83`) share the file with the private `Content` and an
    `impl Runtime`; seams-kernel moves them to a kernel-only file. Likewise `spawn`,
    the `apply_components` it calls and `collision_from_scene`
    (`runtime/scene.rs:293-418`, which name only core types) share `scene.rs` with
    `RuntimeSnapshot` and `impl Runtime`, and move to a kernel-only file.
  - `scheduled_events` -> `Runtime`: two `impl Runtime` blocks (`:117`, `:196`) and
    `EventTrace::capture(&Runtime)` (`:161`). seams-kernel moves the two `impl Runtime`
    blocks (`:117-147`, `:196-202`) to the top crate's `runtime/scheduled.rs`. It keeps
    the public `EventTrace` in `scheduled_events` (so
    `engine_project::scheduled_events::EventTrace` keeps its path) and retypes `capture`
    to `&impl RuntimeHost`, like `NetworkSettings::from_runtime`: its body then calls
    `events::delivered_records(host.world())` instead of `runtime.delivered_events()`,
    and every existing call, which passes a `&Runtime`, compiles unchanged.
  - Document-half edges: `catalog` -> `video::{descriptor, VIDEO_PLAYER_COMPONENT,
    VideoPlayerComponent}`, `xr::{descriptor, XR_SETTINGS_COMPONENT, XrSettings}` and
    `acoustics::{descriptors, validate_component}` (`catalog.rs:53-115`);
    `schema/project.rs` -> `acoustics::{validate_scene, validate_document,
    MAX_BAKED_DOCUMENT_BYTES}` (`:305`, `:349-350`); and, into an area,
    `schema/model.rs:33` -> `scripting::ScriptFunctionDecl` (the `Project` field
    `script_functions`; `scripting/functions.rs` also holds runtime code over
    `ScriptState`). These are document halves: seams-docs-world moves the `acoustics`
    one and seams-docs-ui the `video`, `xr` and `scripting` ones to the core layer.
- Area-to-area imports (a `crate::<area>` scan of each area's files): `simulation` ->
  `networking`, `graphs`, `world`; `world` -> `simulation`, `sequencer`, `document`;
  `sequencer` -> `networking`, `simulation`, `world`; `ai` -> `gameplay`, `simulation`,
  `graphs`; `gameplay` -> `graphs`; `scripting` -> `graphs`; `graphs` -> `simulation`,
  `scripting`; `acoustics` -> `simulation`; the UI modules import each other inside the
  proposed UI crate. Four of these are cycles or upward edges in the proposed layout;
  one stays inside a crate and three need a seams move:
  - `world` <-> `sequencer`: both go to `engine-project-world`, so the cycle stays
    inside one crate.
  - `graphs` <-> `scripting`: broken by layering, not kept in one crate. `graphs` goes
    to the core, and both of its area imports are document halves that move down with
    it: `scripting::project_check` (`scripting/check.rs`, the graph kind's project
    check) and the `simulation::load_clip` and `imported_skeleton` asset loaders. The
    runtime half of `scripting` (`scripting/runtime.rs` and `scripting/runtime/`, which call `graphs`) stays in
    `engine-project-logic` and imports the core.
  - `simulation` -> `world`: `simulation/navigation.rs` reads the
    `world::coordinates::WorldOrigin` resource (`#[derive(Resource)]`,
    `world/coordinates/mod.rs`), a runtime value, not a document half. `simulation` is
    extracted before `world`, so `WorldOrigin` moves to the runtime kernel in the core
    and `world::coordinates` re-exports it.
  - `world` -> `document`: `world/pcg/generate.rs` calls the `pub(crate)`
    `document::prefab_entities`, and `document` stays in the top crate. The function
    reads only `schema` and the `simulation::remap_animation_bindings` JSON remap, so
    both move to the core (`prefab_entities` beside `schema`, the remap with the
    simulation document half) and `document` calls them there.

## Measurements

### Compile time

Machine: Windows 11, 24 logical cores, source on an HDD (`D:`), target directory
`F:/Build-Targets/node-project-split` on an SSD, toolchain 1.99.1 from
`rust-toolchain.toml`, dev profile, `-j 8` (the machine-wide hardware lock granted 8
of 24 cores), fresh target directory, one run each, 2026-12-20.
**Machine-load caveat:** other sessions ran Cargo builds and tests at the same time
(10-16 of 24 cores in use by other holders, the source HDD saturated), so absolute
times are inflated and noisy; read the ratios, not the seconds.

| Measurement | Command | Result |
| --- | --- | --- |
| Cold build, engine-project and dependencies | `cargo build -j 8 -p engine-project --timings` | 112.9 s |
| engine-project unit in that build | `--timings` report | 44.4 s (front-end 32.1 s, codegen 12.3 s), starts at 68.3 s, nothing else running |
| No-op rebuild | `cargo build -j 8 -p engine-project` | 0.9 s |
| Incremental, private fn added to `ui_tree/tree.rs` | same, `--timings` | 7.6 s (unit 6.8 s: front-end 5.7 s, codegen 1.1 s) |
| Incremental, private fn added to `threading.rs` | same | 6.9 s |
| `cargo check`, first run after the build | `cargo check -j 8 -p engine-project` | 60.4 s (re-checks the dependencies too) |
| Incremental `cargo check`, `ui_tree/tree.rs` edit | same | 10.9 s |
| Test binaries (81) | `cargo test -j 8 -p engine-project --no-run` | not measured: the shared `F:` SSD ran out of space (96 MB free) while linking, after the target directory had reached 9.1 GB |

What the numbers say:

- **Cold and CI builds:** engine-project is 39% of the cold build and runs alone at
  the end of it: one rustc front-end thread for 32 s while the other granted jobs sit
  idle. This is the cost a split can cut. Scaling front-end and codegen time by lines
  (0.38 s and 0.15 s per 1,000 lines here), C's critical path is core (20.5k) -> net
  (3.6k) -> sim (13.7k) -> world or logic (8.4k) -> top (8k), about 54k lines or about
  21 s of front-end plus the last crate's codegen, about 23 s, with `ui` (21k) in
  parallel: about 21 s (19%) off every cold build and about 12 s off the front-end of
  every cold `cargo clippy` or `cargo check`, on each CI runner. This is an estimate
  from one noisy run; the [phase-2 gate](#phase-2-gate) re-measured it: 21% off the span of
  the project crates.
- **Where the saving appears:** only when two project crates compile side by side. With
  only the core extracted, core (20.5k) -> top (64k) is strictly serial: the same 32 s
  front-end, minus at most the overlap of the core's codegen (about 3 s), so a
  measurement there cannot show the gain. The first point with parallel work is after
  `std-project-split-net`: `ui` (21k) and `net` (3.6k) both depend only on the core,
  and the per-line model predicts core -> net -> top (20.5k + 3.6k + 38.4k = 62.5k
  lines) at about 24 s of front-end plus the top's 6 s of codegen, about 30 s instead
  of 44 s, with `ui` beside net and top.
- **Incremental edits:** already cheap (7 s) because rustc incremental reuses most of
  the crate; a split saves at most a few seconds here, and an edit to the core
  rebuilds every area crate. Incremental time does not decide between the options.
- **Tests:** 81 binaries each link the whole crate and its dependency tree, which is
  what filled the disk; integration tests of an area crate link only that crate's
  subtree.

### Phase-2 gate

Status: **passed**, measured by root on 2026-12-22, so phase 2 goes on with
`std-project-split-sim`. `std-project-split-net` set it up. The comparison is the gate of
[Decision](#decision) phase 2: baseline `dea343f3` (the commit before
`std-project-split-core`) against the split head `5a17fb25`, two cold builds each,
interleaved.

**Corrected expectation**, written before the runs. Compile time above predicts about 30 s by placing `ui` beside
`net` and the top crate. That is wrong: `engine-project` re-exports `ui_tree` and calls it from
`runtime/`, so it depends on `engine-project-ui` and waits for its metadata; only `net` runs
beside `ui`. The core also became larger than estimated (the correction in Decision). Lines of
`src` after `std-project-split-net` (`wc -l`): core 34,717, `ui` 12,892, `net` 3,538, top 34,487. The same
per-line model (0.38 s front-end and 0.146 s codegen per 1,000 lines) gives core -> `ui` ->
top, 82,096 lines, about 31 s of front-end plus 5 s of top-crate codegen, so about 36 s
against about 45 s for the same 85,634 lines in one crate: about 20% shorter, near the 15%
threshold.

The commands, for Git Bash in the split checkout, on one machine, under one hardware lease for
the whole block. They fetch first, so no timed build downloads, and every run has a fresh
target directory:

```sh
split=$PWD
baseline=F:/Worktrees/split-gate-baseline
out=F:/Build-Targets/split-gate
git worktree add --detach "$baseline" dea343f3
mkdir -p "$out"
(cd "$split" && cargo fetch --locked)
(cd "$baseline" && cargo fetch --locked)
for run in baseline-1 split-1 baseline-2 split-2; do
  case $run in baseline-*) src=$baseline ;; *) src=$split ;; esac
  (cd "$src" && CARGO_TARGET_DIR="$out/$run" cargo build -j 8 -p engine-project --timings) || break
  cp "$out/$run/cargo-timings/cargo-timing.html" "$out/$run.html"
  rm -rf "${out:?}/$run"
done
for run in baseline-1 split-1 baseline-2 split-2; do
  node -e '
    const html = require("fs").readFileSync(process.argv[1], "utf8");
    const units = JSON.parse(html.match(/const UNIT_DATA = (\[[\s\S]*?\]);\s*const /)[1])
      .filter((u) => /^engine-project(-|$)/.test(u.name));
    const start = Math.min(...units.map((u) => u.start));
    const top = units.find((u) => u.name === "engine-project");
    console.log(process.argv[1], "span", (top.start + top.duration - start).toFixed(1));
    for (const u of units) console.log("  ", u.name, "start", u.start, "duration", u.duration);
  ' "$out/$run.html"
done
git worktree remove "$baseline"
```

The span runs from the start of the first `engine-project*` unit to the end of the
`engine-project` unit; on the baseline that is the one `engine-project` unit. The gate passes
if the shorter split span is at least 15% shorter than the shorter baseline span. The report
parser reads the `UNIT_DATA` of the HTML report; if a later Cargo changes that format, read
the start and duration of the units from the report itself.

| Run | Commit | Whole build | Project span | Units (start, duration) |
| --- | --- | --- | --- | --- |
| baseline-1 | `dea343f3` | 89 s | 31.1 s | `engine-project` (58.64, 31.14) |
| split-1 | `5a17fb25` | 71 s | 22.5 s | core (48.41, 14.84), `ui` (58.75, 3.90), `net` (58.75, 1.55), top (61.02, 9.89) |
| baseline-2 | `dea343f3` | 78 s | 27.9 s | `engine-project` (49.84, 27.90) |
| split-2 | `5a17fb25` | 70 s | 22.0 s | core (47.44, 14.36), `ui` (57.27, 3.84), `net` (57.27, 1.44), top (59.31, 10.15) |

Units are in seconds from the start of the build; core, `ui`, `net` and top are
`engine-project-core`, `engine-project-ui`, `engine-project-net` and `engine-project`.

Machine and load: desktop with 24 logical cores and an RTX 5080, `-j 8`, an exclusive
hardware lease for all four runs, no compiler cache, rustc 1.99.1.

**Verdict: passed.** Shortest against shortest, the project span is 22.0 s instead of 27.9 s,
21% shorter; the rule asks for 15%. The corrected expectation (about 20% shorter) holds,
although every span is shorter than the model's seconds, which came from a loaded machine. The
shorter whole build went from 78 s to 70 s, 10%. The two baseline spans differ by 3.2 s and the
split ones by 0.5 s, so the size of the gain is less certain than its direction: even the longer
split span is 19% shorter than the shorter baseline span.

### Downstream import surface

First-level names after `engine_project::` (modules and root items, braced `use`
lists expanded), counted by a scan of every `.rs` file outside the crate:

| Dependent | Files | Paths | Modules used | Root items used |
| --- | --- | --- | --- | --- |
| `engine-desktop` | 67 | 318 | 18 | 18 |
| `engine-mcp` | 35 | 145 | 16 | 14 |
| `engine-tooling` | 25 | 107 | 11 | 17 |
| `engine-editor` | 11 | 34 | 6 | 7 |
| `engine-steam` | 8 | 33 | 6 | 8 |
| `engine-ui-render` | 8 | 30 | 5 | 2 |
| `engine-world-render` | 15 | 27 | 2 | 3 |
| `engine-xr` | 5 | 13 | 3 | 1 |
| `engine` facade | 1 | 9 | 3 | 6 |
| `engine-physics-render` | 6 | 7 | 1 | 1 |
| `engine-editor-graph` | 2 | 4 | 2 | 0 |

In total 64 distinct first-level names, 36 of them modules; examples and the game
template reach the crate as `engine::project` (19 files). `Project::load` alone has
about 90 call sites outside the crate. Any option that changes a public path breaks
these; any option that keeps `engine_project::<module>::<item>` paths breaks none.

## Options

Per option, the criteria are compile time, public surface, downstream breakage and
test layout.

**A. One crate per module group, `engine-project` as a re-exporting facade.** Crates
along schema/document, runtime, UI tree, simulation, world, gameplay, networking and
render extraction. Compile time: as C at best (about 23 s instead of 44 s on the
critical path); the runtime and render-extraction crates sit at the top and add
crates without shortening it. Public surface: every crate's surface
becomes public API, including the runtime kernel types the cycles need. Downstream: none
if the facade re-exports every crate at its old module path. Test layout: tests move
with their crate and link only it. Blocker: the cycles above. Splitting `schema` from
the areas whose validators it calls, and `runtime` from the areas that read its kernel,
needs either a global registration table (stable Rust has none without a link-section
crate such as `linkme`), a newtype `Project` with `Deref` in the facade (breaks struct
literals and splits one type into two), or moving the document halves down. A also
gives the runtime its own crate, which buys nothing because it is the top of the graph.

**B. One crate, `pub(crate)` modules and enforced boundaries.** Split the 25 oversize
files, narrow each area to a facade module, and check the layer rule with a script.
Compile time: unchanged, the measurements above are B (44 s serial unit cold, 7 s
incremental). Public surface: can narrow, but
only by breaking the 64 names downstream uses, so in practice unchanged. Downstream:
none. Test layout: unchanged, 81 binaries that each link the whole crate. B fixes file
size and readability but keeps the 44 s single-threaded unit at the end of every cold
and CI build.

**C. Hybrid (chosen).** A core crate below the areas, area crates for the large runtime
groups, and `engine-project` kept as the top crate: it owns `Runtime`, `SceneDocument`
and the small integration modules and re-exports everything at the old paths. The
cycles are broken by layering, not registration: the document half of every area
(authored component types, built-in descriptors, `validate_component`,
`validate_scene` and asset loaders) lives in the core next to `schema` and `catalog`,
continuing the existing `schema/light_docs.rs` pattern; the runtime half (ECS systems,
services, extraction) lives in the area crate. Compile time: about 23 s instead of
44 s on the cold critical path (estimate above), incremental about the same. Public surface: the
core exposes the kernel and document types the areas share; area internals stay
`pub(crate)`. Downstream: none, provided every module split between the core and an
area crate re-exports both halves by name at its old path (Decision phase 2); checked
in every node by the `public_paths` compile test, `cargo check --workspace` and the
template and examples scripts. Test layout: tests that need only one area crate move with it;
tests that drive `Runtime` stay in `engine-project`, grouped into one binary per area
(appendix).

## Decision

Option C, carried out in three phases, each as PR nodes of at most about 1,500
counted lines (appendix):

1. Seams, inside the current crate: make the target layering true before any crate
   exists. Every area's document half imports only core-layer modules; the runtime
   kernel imports nothing above it. A new `scripts/ci/check-project-layers.sh`
   (a `grep` allowlist of `crate::<module>` edges per layer, each `use` statement
   joined onto one line first, plus a `Runtime` type-and-path match in area and core
   files) enforces it in CI. A `crate::runtime::` import from an area or core file is
   allowed only for a kernel item name (the core row of the target-crate table). The
   `Runtime` match strips `//` comments, joins each `use` statement onto one line as the
   allowlist does, and matches only type and path positions, so error strings and the
   `PcgMode::Runtime` variant do not trip it, while a braced import split over three lines
   (`use crate::{`, `Runtime as Host,`, `};`), whose code then names only `Host`, still
   does (an import that is never used already fails clippy's `-D warnings`). The
   kernel files carved from `runtime/mod.rs`'s module (`runtime/resources.rs` and the
   new `runtime/{spawn,frame,script_registry}.rs`) must not glob-import their parent:
   `runtime/mod.rs` stays in the top crate and re-exports top items (`RuntimeAudio`,
   `RuntimeSnapshot`, `ExtractionStats`), so a `use super::*;` there would reach them
   without a `crate::<module>` path the allowlist sees. seams-kernel replaces
   `resources.rs`'s `use super::*;` with explicit imports and writes the new files
   with explicit imports, and the script rejects `use super::*` in those four files.
   The match scans an explicit list of core and area paths under `crates/engine-project/src`
   and skips the top crate's files: `lib.rs` (which stays in the top crate and
   re-exports `Runtime` in its top-level `pub use runtime::{...}`), `runtime/` other
   than the kernel files, `document.rs`, `acoustics.rs`, `acoustics/`, `audio.rs`,
   `video.rs`, `xr.rs`, `ml.rs` and `host_service.rs`. seams-kernel adds the new
   kernel files (`runtime/{spawn,frame,script_registry}.rs`) to the list, and the
   seams-docs nodes add each document-half file they create:

   ```sh
   core='schema catalog.rs content content_roots.rs persistence threading.rs input
     events.rs scheduled_events.rs transforms.rs walk.rs services.rs ui.rs gameplay2d.rs
     graphs.rs model_import.rs model_import rendering3d.rs lights.rs post.rs
     raytracing.rs indirect.rs particles.rs lighting2d.rs runtime/resources.rs'
   areas='ui_tree accessibility.rs captions remap_ui.rs localization world_text.rs
     networking simulation world sequencer.rs sequencer ai gameplay scripting'
   p='(crate::|runtime::|[&(<{,][[:space:]]*|&mut[[:space:]]+|impl[[:space:]]+|for[[:space:]]+|->[[:space:]]*|:[[:space:]]+)Runtime\b|\bRuntime::'
   # Join each use statement onto its first line; number lines with a tab, not a
   # colon, so `:[[:space:]]+Runtime` cannot match the number prefix.
   j='/^[[:space:]]*(pub(\([^)]*\))?[[:space:]]+)?use[[:space:]]/ { n = NR; s = $0;
     while (s !~ /;/ && (getline l) > 0) s = s " " l; print n "\t" s; next }
     { print NR "\t" $0 }'
   cd crates/engine-project/src
   for f in $(find $core $areas -name '*.rs'); do
     sed -E 's://.*$::' "$f" | awk "$j" | grep -E "$p" | sed "s|^|$f:|"
   done
   ```

   On `d873830` this list covers 199 of the 225 `src` files and the loop prints exactly
   the four area files and one core file named in Context, 19 lines: `networking/mod.rs`
   (9 lines; its multi-line `use crate::{...}` import of `Runtime` is reported at the
   statement's first line, `:7`), `networking/settings.rs` (1),
   `simulation/physics/request.rs` (3), `world/water/request.rs` (2) and
   `scheduled_events.rs` (4). The unjoined loop prints the same 19 lines, but misses
   the aliased multi-line import above, and a line-start match such as
   `^\s*Runtime\b` is not usable because it hits the `PcgMode::Runtime` variant
   definition (`world/pcg/component.rs:21`). Adding `lib.rs` would
   add a sixth file (`lib.rs:59`, the `Runtime` re-export), which is why it is not in
   the list. The allowlist has no `simulation` -> `world`, area -> `document`, area or
   core -> `runtime` (other than kernel items), area or core -> `Runtime`, core ->
   area or top module, or `services` -> `networking` edge, so it rejects every edge in
   Context that crosses a layer. Until each is moved,
   `std-project-split-seams-kernel` lists it as a named known violation, and the node that removes it deletes the entry, after
   which any such import fails CI:
   - `services` -> `runtime::ScriptRegistry`, `rendering3d` -> `runtime::RenderFrame`,
     `ui_tree` -> `runtime::DrawState` and `scheduled_events` -> `Runtime`: none needs
     an entry, because seams-kernel moves the kernel items of `runtime/scripts.rs`,
     `runtime/render.rs` and `runtime/scene.rs` into kernel-only files
     (`runtime/{script_registry,frame,spawn}.rs`, re-exported from `runtime/mod.rs`, so
     no import path changes), moves the two `impl Runtime` blocks out of
     `scheduled_events.rs` and retypes `EventTrace::capture` to `&impl RuntimeHost`, in
     the change that adds the script.
   - Core document edges (`schema`, `catalog` and `graphs` into area and top modules,
     Context): listed per importing file; seams-docs-world and seams-docs-ui move each
     document half to the core layer and delete its entries.
   - `simulation` -> `world::coordinates::WorldOrigin`: seams-kernel moves the resource
     to the kernel.
   - `services` -> `networking::is_attached`: seams-kernel moves the attached check out
     of `services::prepare_scene` into `Runtime::prepare_transition`
     (`runtime/scene.rs`), as the first step. The other caller,
     `services::request_scene`, stays in the core, so the runtime installs the same check
     as the kernel resource `SceneChangeGuard` and `request_scene` runs it first. The
     error code and the order of checks do not change and `ep/tests/networking.rs` keeps
     passing unchanged. (Corrected by seams-kernel: this record first said that
     `prepare_transition` was the only caller.)
   - `networking` -> `Runtime`: seams-kernel adds a kernel trait, `RuntimeHost`
     (`active_scene`, `running`, `world`, `world_mut`), to `runtime/resources.rs` and
     implements it for `Runtime` in the top crate (`runtime/host.rs`); the four
     `attach_*` functions and `NetworkSettings::from_runtime` take
     `&mut impl RuntimeHost` (`&impl RuntimeHost` for `from_runtime`) instead of
     `Runtime`, and the private helpers likewise. Every existing call, which passes a
     `Runtime`, compiles unchanged, and `networking` then needs nothing above the core.
     `scheduled_events::EventTrace::capture` takes `&impl RuntimeHost` the same way
     (Context).
   - `simulation::physics::request` and `world::water::request` -> `Runtime`: these
     functions build a `Runtime`, so no kernel view can replace it, and they move to the
     top crate at extraction (phase 2). `std-project-split-sim` moves `query_scene`,
     `debug_scene` and `simulate` to the top crate's `simulation/physics.rs`, leaving
     `run_query` and `summarize` in the area crate; `std-project-split-world` splits
     `sample_scene` into a `World`-only `sample_world` in the area crate and the
     `Runtime` run in the top crate's `world/water.rs`. Each deletes its entry.
   - `world` -> `document::prefab_entities`: seams-docs-ui moves it to the core layer.
   The same script fails on any glob re-export from another project crate
   (`pub use engine_project_[a-z]+::.*\*`), which enforces the phase-2 no-glob rule.
   Each extraction also keeps the layer order of the crate chain, so no area imports one
   extracted after it. This is option B's boundary work, done first so it pays off even
   if phase 2 stopped.
2. Extraction: create the crates by `git mv` of whole files. Git counts a rename as
   only its edited lines (checked: a 500-line file moved with one `use` line changed
   counts 2 lines in `git diff --shortstat`), so each extraction node is the rewritten
   paths, manifests and re-exports. `engine-project` re-exports every moved module at its
   old path, so downstream code and the `engine::project` facade do not change.
   Re-export rule, because most areas are split by file between the core and an area
   crate (for example `world/terrain/{component,assets}.rs` in the core,
   `world/terrain/service.rs` in `engine-project-world`): each area crate's module tree
   mirrors the old path, and every module that has a document half re-exports that
   half from the core explicitly by name at the same path: each item the old module
   re-exported (`world/terrain/mod.rs` in `epw` keeps `pub use service::{...};` and adds
   `pub use engine_project_core::world::terrain::{TerrainComponent, TerrainMaterial,
   load_terrain, mapped, ...};`), and each public submodule as a named module
   re-export. No glob re-export from another project crate (`pub use
   engine_project_core::...::*`) is allowed, because a local submodule or item of the
   same name silently shadows the glob's item; the layer script rejects them. The top
   crate then re-exports the whole area module
   (`pub use engine_project_ui::ui_tree;`, `pub use engine_project_net::networking;`)
   wherever it adds nothing to it.
   Each extraction node also makes `pub` (or `#[doc(hidden)] pub` for kernel internals)
   every `pub(crate)` core or kernel item that area or top-crate files use, such as
   `spawn`, `collision_from_scene`, `delivered_records` and `walk`, and counts those
   lines in its size; its brief cross-references `rg -n "pub\(crate\)"` over its paths
   against the importers. A whole-module re-export cannot add items, so the two
   modules the top crate adds to are local modules instead: `ep/src/simulation/` and
   `ep/src/world/` re-export each item and public submodule of the area module by name
   (`pub use engine_project_sim::simulation::{animation, navigation, ...};`), and their
   `physics` and `water` submodules re-export the area submodule's items by name and
   define the `Runtime`-building `query_scene`, `debug_scene` and `sample_scene`
   (Decision phase 1), so `engine_project::simulation::physics::query_scene` and
   `engine_project::world::water::sample_scene` keep their paths.
   A compile-only test, `ep/tests/public_paths.rs` (added by
   `std-project-split-seams-paths`), names every `engine_project::` item path that
   code outside the crate uses (the 64 first-level names and their item paths from the
   import scan in Measurements, as `use engine_project::<path> as _;` lines), plus the
   public functions that take or build a `Runtime`, which this split moves or retypes
   (`networking::{attach_server, attach_client, attach_endpoint_server,
   attach_endpoint_client}`, which only the crate's own tests call,
   `simulation::physics::{query_scene, debug_scene}` and `world::water::sample_scene`)
   and the module path `scheduled_events::EventTrace` (downstream code names only the
   root re-export `engine_project::EventTrace`, but the module path is public too) and,
   in an uncalled function, calls of `NetworkSettings::from_runtime(&runtime)` and
   `EventTrace::default().capture(&runtime, 0)` (a `use` cannot name an associated
   function or method), so a dropped path fails `cargo test`. It cannot catch a shadowed path: a
   local item that shadows a glob-imported one still resolves. The glob ban in the layer
   script prevents that case. Every extraction node keeps the test, `cargo check
   --workspace` (the in-workspace dependents), `check-template.sh` and
   `check-desktop-examples.sh` (the game template and examples, which reach the crate
   as `engine::project` outside the workspace build) green; nodes may add paths to the
   test but never remove one.
   Gate, at the first point where project crates compile in parallel:
   `std-project-split-net` (core, `ui` and `net` extracted; `ui` and `net` depend only
   on the core) records two cold `cargo build -j 8 -p engine-project --timings` runs of
   its head and two of a fresh baseline (the commit before `std-project-split-core`,
   in its own fresh target directory), interleaved baseline, split, baseline, split, on
   the same machine in the same node so both share the same load, at the same `-j`.
   It compares the shortest span from the start of the first `engine-project*` unit to
   the end of the `engine-project` unit against the shortest baseline `engine-project`
   unit, and against the per-line model's prediction (about 30 s on the 44 s baseline,
   Measurements). Root continues phase 2 if the split span is at least 15% shorter
   than the fresh baseline unit (the margin covers run-to-run noise); otherwise root
   stops phase 2 there and `sim`, `world` and `logic` stay modules of the top crate,
   with their seams work kept. A result far from the model's prediction is recorded
   with the likely cause either way.
3. Standards: per new crate, the oversize-file splits (procedure step 5) and the
   docs, panics, types and lints steps (2-4, 6). Step 1 is already met: the crate
   has no `anyhow` and returns its typed diagnostic `engine_project::Error` (a
   `Vec<Diagnostic>` with codes and paths). **Deviation, accepted by root
   (plan owner) on 2026-12-21:** the `std-errors-core` decision (option A, confirmed by the plan
   owner) says each library crate exposes a `thiserror` error enum, and this node's
   edge note says new crate boundaries get their own error enums. This record proposes
   instead that the new crates share the core's `engine_project_core::Error`
   (re-exported at `engine_project::Error`) for the failures they already have, and add
   a `thiserror` enum that converts into it only for failure modes of their own; see
   Consequences for the reasons. The fallback, had it been rejected: each extraction node adds a
   per-crate `thiserror` enum that the crate's functions return, with a `From` into
   `engine_project_core::Error` that keeps every diagnostic code and path; public
   functions that downstream code calls then change their error type, so "no public
   path changes" still holds for paths but those call sites break, and root weighs that
   against the v0.2.0 breaking boundary.

Corrected by `std-project-split-core`: this record first left every runtime half of
`ui_tree` and `accessibility` to `engine-project-ui`. An inherent `impl` must be in the crate
of its type, and public methods of the authored UI types are such impls: the `UiNode` and
`UiTree` constructors, `UiTree::layout`, `UiRoot::extract_draws`,
`AccessibilitySettings::scaling` and `caption_settings`. To keep those calls unchanged the core
also takes `ui_tree/{builder,layout,chrome,render,text,text_edit}.rs`, the per-item text source
of the bindings, `AccessibilityControl`, `UiScaling` and `CaptionSettings`, about 3,500 lines
more than estimated, with `taffy`. `engine-project-ui` keeps `SelectingTextBackend` (it names
the shaping backend), interaction, bindings, documents and the ECS integration; the
`ui-size-6` (`render.rs`) and `ui-size-7` (`layout.rs`) splits are therefore core files.

Carried out by `std-project-split-net`: `engine-project-ui` and `engine-project-net` hold the
whole files of their modules, and the top crate re-exports `accessibility`, `captions`,
`localization`, `remap_ui`, `ui_tree`, `world_text` and `networking`. The items that only the
top crate's `runtime/` calls (`captions::{register, tick}`, `world_text::{WorldTextDraw,
extract, extract_items}`) are now `#[doc(hidden)] pub`.

Carried out by `std-project-split-sim`, after the phase-2 gate passed: `engine-project-sim` holds
the runtime half of `simulation`. The top crate's `simulation/` re-exports it by name, and its
`simulation/physics.rs` defines `query_scene`, `debug_scene`, the private `simulate` and the
`MAX_QUERY_TICKS` that only `simulate` checks. `summarize`, which `debug_scene` calls, is now
`#[doc(hidden)] pub`. The layer script knows `simulation` as a local module of the top crate: its
files are not an area's, and a `crate::` or `super::` path in an area that ends in a public item
defined there (such as `query_scene` or `MAX_QUERY_TICKS`) fails the check. The script does not see
a use through an imported module name, such as `physics::query_scene` after
`use crate::simulation::physics`; the compiler rejects that once the area is a crate of its own.

Carried out by `std-project-split-logic`, which also covers `std-project-split-world`:
`engine-project-world` holds the runtime halves of `world` and `sequencer`. The top crate re-exports
`sequencer` as a module and has a local `world/`, which re-exports the area's by name.
Its `world/water.rs` defines `sample_scene` with its input checks and the `MAX_SAMPLE_POINTS` and
`MAX_SAMPLE_TICKS` they use. The area crate's `sample_world`, `#[doc(hidden)] pub`, reads the report
from the `World`.

`engine-project-logic` holds the runtime halves of `ai`, `gameplay` and `scripting`, which the top
crate re-exports as modules; the `text-scripting` feature of `engine-project` now turns on the same
feature there. With it every area is a crate of its own, so the compiler rejects an upward import
and any use of `Runtime` below the top crate. The layer script no longer scans import paths: it
checks the project dependencies in the manifest of each layer crate against the table below, that
no module of a layer crate comes back into `engine-project`, and the glob ban.

Target crates (sizes are current `src` lines of the modules they take):

| Crate | Takes | Lines | Depends on (project crates) |
| --- | --- | --- | --- |
| `engine-project-core` | `lib.rs` errors, `schema/`, `catalog`, `content`, `content_roots`, `persistence`, `threading`, `input`, `events`, `scheduled_events` (`ScheduledEvent`, `EventSchedule` and their loading, and `EventTrace` with `capture` taking `&impl RuntimeHost`; the two `impl Runtime` blocks go to the top crate), `transforms`, `walk`, `services`, `ui` (modal UI model), `gameplay2d`, `graphs`, `model_import`, render component data (`rendering3d`, `lights`, `post`, `raytracing`, `indirect`, `particles`, `lighting2d`), the runtime kernel (`runtime/resources.rs` with the `RuntimeHost` trait; `spawn`, `apply_components` and `collision_from_scene` from `runtime/scene.rs`; the frame types `RenderFrame`, `Draw`, `DrawSpace`, `DrawState`, `BlendMode`, `DrawMotion` and `snap_to_pixels` from `runtime/render.rs`; `NativeScript`, `ScriptFactory`, `ScriptRegistry`, `register_script` and `spawn_owned` from `runtime/scripts.rs`; `WorldOrigin`), `prefab_entities`, every area's document half | about 20,500 | none |
| `engine-project-ui` | `ui_tree/`, `accessibility`, `captions/`, `remap_ui`, `localization/`, `world_text` runtime halves | about 21,300 | core |
| `engine-project-net` | `networking/` runtime half (written against `RuntimeHost`, Decision phase 1) | about 3,600 | core |
| `engine-project-sim` | `simulation/` runtime half, without `query_scene`, `debug_scene` and `simulate` | about 13,650 | core, net |
| `engine-project-world` | `world/`, `sequencer`, `sequencer/` runtime halves, without the `Runtime` run of `sample_scene` | about 8,250 | core, net, sim |
| `engine-project-logic` | `ai/`, `gameplay/`, `scripting/` runtime halves | about 8,400 | core, sim |
| `engine-project` | `runtime/` (without the kernel: `scene.rs` keeps `RuntimeSnapshot` and its `impl Runtime`, `render.rs` the private `Content` and its `impl Runtime`, `scripts.rs` `ActiveScript`, `invoke_owned`, `despawn_owned`, `destroy_script` and its `impl Runtime`; with the new `runtime/scheduled.rs`: the `Runtime::enqueue_scheduled_events` and `delivered_events` impls from `scheduled_events.rs`; the new `runtime/host.rs`: `impl RuntimeHost for Runtime`), local `simulation/` and `world/` modules (by-name re-exports plus `simulation::physics::{query_scene, debug_scene}` and `world::water::sample_scene`, Decision phase 2), `document`, `acoustics` runtime half, `audio`, `video`, `xr`, `ml`, `host_service`; re-exports | about 8,100 | all of the above |

Document halves are estimated at about 6,900 lines (the `component.rs`, descriptor,
`validate_*` and loader code of the areas); the seams nodes fix the exact cut.

`crates/engine-project/src/threading.rs` (thread affinity, from `thread-affinity`)
goes to `engine-project-core`: `schema::ThreadingManifest` names its `AffinityMode`,
and it needs only `persistence` and `engine-cpu`. `Runtime::start` and the per-tick
`frame_tick` call stay in `engine-project`'s `runtime/`, so the start-up order in
[Threading](../threading.md) does not change.

## Rejected options

- **A, full split with a facade:** the runtime and schema hubs force either global
  registration (new dependency and link-order risk), a two-type `Project`, or exactly
  C's document/runtime layering; with that layering in place, a separate runtime crate
  and separate render-extraction crate add crates without shortening the critical path
  (both sit at the top and depend on every area).
- **B, one crate with enforced boundaries:** keeps the 44 s serial unit on every cold
  and CI build (incremental cost is about equal across the options) and gives no area a
  test subtree of its own; its boundary work is kept as phase 1 of C.
- **Registration table for validators and descriptors** (variant of A or C): `Project::load`
  is called before any host could register anything (about 90 downstream call sites,
  plus tests), so validation would silently depend on initialisation order.
- **An error enum per new crate for its existing failures** (the `std-errors-core`
  option A default; the deviation from it is accepted, Decision phase 3):
  the area functions that move return `engine_project::Result` today and are public
  API, so giving them a per-crate enum either changes their signatures (breaks the
  no-path-change rule and downstream `?` sites) or wraps the same diagnostic list in a
  second type that adds a conversion and no information; the diagnostic codes and
  paths are the machine contract
  ([Project format](../project-format.md#revisions-and-diagnostics)).

## Consequences

- No public path changes; the v0.2.0 breaking boundary is not needed for this work.
- Errors: accepted deviation (root, 2026-12-21) from the `std-errors-core` decision (option A, one
  `thiserror` enum per library crate) and from this node's edge note. The new crates
  share `engine_project_core::Error`, because their public functions already return
  it and its diagnostic codes are the machine contract; a crate adds its own
  `thiserror` enum, converting into it, only for new failure modes. The fallback, had it been
  rejected, is in Decision phase 3.
- Areas can no longer reach `runtime/mod.rs` or name `Runtime`; code that needs a new
  kernel item adds it to the core, which the layer check makes visible in review. Area
  code that needs live runtime state takes `impl RuntimeHost`; a function that builds a
  `Runtime` lives in the top crate, in a local module at the area's path.
- The four `networking::attach_*` functions, `NetworkSettings::from_runtime` and
  `scheduled_events::EventTrace::capture` become generic over `RuntimeHost`. Their paths and every call that passes a `Runtime` stay
  the same; only their rustdoc signatures change.
- Dependent roadmap nodes that name `engine-project` paths (`render-pipelining-thread`
  `runtime/retained.rs`, `fx-particles-gpu-pools` `particles.rs` and
  `runtime/render3d.rs`, `video-sprite-streams` video adapter, `editor-open-project`
  persistence) are rewired by root to the node that last owns each path.

## Appendix: area nodes for std-project-split

Proposed replacement for the placeholder node `std-project-split` (root edits the
roadmap; this record does not). Every ID carries the alias `std-project-split` and joins
a group of that name. Sizes are estimated counted lines (added plus deleted, moved code
twice, renames only by their edits, per the roadmap Assumptions): splits as
2 x (N - 650) plus about 10% rewrite, from `wc -l` on `d873830`; docs gaps from a scan
of public items without `///` (about 2,700 in all, at about 2 lines each). Functions
over 100 lines (`clippy::too_many_lines`) are not counted and may add a node per crate.
Abbreviation: `ep` = `crates/engine-project`, `epc`/`epu`/`epn`/`eps`/`epw`/`epl` =
the new `crates/engine-project-{core,ui,net,sim,world,logic}`.

Every node keeps `cargo test --workspace --locked`, `cargo check --workspace`,
`bash scripts/ci/check-template.sh` and `bash scripts/ci/check-desktop-examples.sh`
green and changes no public `engine_project::` path; from `std-project-split-seams-paths`
on, `cargo test` includes the `ep/tests/public_paths.rs` compile test of every
downstream item path, which nodes extend but never shrink. Each extraction node's
acceptance also checks the phase-2 re-export rule: every module split between the core
and its crate re-exports the core half by name at the old path, and the layer script's
glob ban passes. Size nodes keep module paths
(the parent re-exports the new submodules), so they never conflict with a later
extraction node. A crate's lints node adds the step-6 marker, so it comes after the
crate's size nodes.

| ID | Owned paths | Depends on | Size |
| --- | --- | --- | --- |
| `std-project-split-seams-paths` | `ep/tests/public_paths.rs` (new, compile-only test of every downstream item path, Decision phase 2) | the placeholder's edges: `std-project-split-decision`, `std-foundations-core`, `std-foundations-graph`, `acoustics-cathedral`, `thread-affinity` | 650 |
| `std-project-split-seams-kernel` | `ep/src/runtime/{resources,scene,render,scripts,mod}.rs` and the new kernel-only `ep/src/runtime/{spawn,frame,script_registry}.rs` (`spawn`, `apply_components` and `collision_from_scene` out of `scene.rs`; the frame types out of `render.rs`; `NativeScript`, `ScriptFactory`, `ScriptRegistry`, `register_script` and `spawn_owned` out of `scripts.rs`, which keeps `ActiveScript`, `invoke_owned`, `despawn_owned`, `destroy_script` and `impl Runtime`; `mod.rs` re-exports them at the same paths), `ep/src/runtime/scheduled.rs` (new: the two `impl Runtime` blocks moved out of `scheduled_events.rs`), `scheduled_events.rs` (keeps `EventTrace`, with `capture` retyped to `&impl RuntimeHost`), `world/coordinates/mod.rs` (`WorldOrigin` moved to the kernel, re-exported here), `simulation/navigation.rs` (its import), `services.rs` and `runtime/scene.rs` (the network-attached check moved to `Runtime::prepare_transition`), `ep/src/runtime/host.rs` (new: `impl RuntimeHost for Runtime`), `networking/mod.rs` and `networking/settings.rs` (the `attach_*` functions, their helpers and `from_runtime` retyped to `RuntimeHost`), `transforms.rs`, `input/`, `events.rs`, kernel `use` lines in area files, `scripts/ci/check-project-layers.sh` (new), one step in `.github/workflows/ci.yml` | seams-paths | 1,000 |
| `std-project-split-seams-docs-world` | document halves of `ep/src/{world,simulation,networking}/` and `acoustics.rs`, callers in `schema/project.rs`, `catalog.rs`, `graphs.rs`, `document.rs`, the layer script | seams-kernel | 1,400 |
| `std-project-split-seams-docs-ui` | document halves of `ep/src/{ui_tree,captions,sequencer,ai,gameplay,scripting,localization}/`, `accessibility.rs`, `video.rs`, `xr.rs`, `world_text.rs`, `lighting2d.rs`, same callers and `schema/model.rs` (`ScriptFunctionDecl`); `prefab_entities` and `simulation::remap_animation_bindings` moved out of `document.rs` and `simulation/mod.rs` into the core layer, and the call in `world/pcg/generate.rs`; the layer script | seams-docs-world | 1,400 |
| `std-project-split-core` | `epc/` (new, `git mv` of the core layer), `ep/src/lib.rs` and `ep/Cargo.toml` (re-exports), `Cargo.toml` `[workspace] members`, the layer script, `ep/tests/public_paths.rs` (add-only) | seams-docs-ui | 1,300 |
| `std-project-split-ui` | `epu/` (new), `ep/src/lib.rs`, `ep/Cargo.toml`, `[workspace] members` | core | 500 |
| `std-project-split-net` | `epn/` (new), same three files; runs the phase-2 gate (Decision) and records its timings in this record; root stops the chain here if it fails | ui | 400 |
| `std-project-split-sim` | `eps/` (new), same three files; `ep/src/simulation/` (new local module: by-name re-exports, `physics.rs` with `query_scene`, `debug_scene` and `simulate` moved out of `simulation/physics/request.rs`), the layer script (deletes its known violation) | net | 850 |
| `std-project-split-world` | `epw/` (new), same three files; `ep/src/world/` (new local module: by-name re-exports, `water.rs` with the `Runtime` run of `sample_scene`, over the area crate's new `sample_world`), the layer script (deletes its known violation) | sim | 700 |
| `std-project-split-logic` | `epl/` (new), same three files | world | 500 |
| `std-project-split-core-size-1` | `epc/src/rendering3d.rs` and new submodules (first half) | core | 1,450 |
| `std-project-split-core-size-2` | `epc/src/rendering3d/` (rest), `post.rs` | core-size-1 | 1,000 |
| `std-project-split-core-lints-a` | `epc/src/{lib.rs items,schema,catalog,content,content_roots,persistence,input,events,scheduled_events,transforms,services,ui,gameplay2d,graphs,model_import}` docs and panics | core-size-2 | 1,300 |
| `std-project-split-core-lints-b` | `epc/src/` render data, document halves, kernel; step-6 marker in `epc/src/lib.rs` | core-lints-a | 1,200 |
| `std-project-split-ui-size-1` | `epu/src/ui_tree/interaction.rs` (move about 650 lines) | ui | 1,400 |
| `std-project-split-ui-size-2` | `epu/src/ui_tree/interaction*` (rest), `epu/src/localization/` | ui-size-1 | 1,300 |
| `std-project-split-ui-size-3` | `epu/src/ui_tree/document.rs` | ui | 1,450 |
| `std-project-split-ui-size-4` | `epu/src/ui_tree/binding.rs` | ui | 1,400 |
| `std-project-split-ui-size-5` | `epu/src/ui_tree/accessibility.rs` | ui | 1,100 |
| `std-project-split-ui-size-6` | `epu/src/ui_tree/shaped_text.rs`, `epc/src/ui_tree/render.rs` | ui | 1,300 |
| `std-project-split-ui-size-7` | `epc/src/ui_tree/layout.rs` | core | 550 |
| `std-project-split-ui-lints` | `epu/src/`, step-6 marker | ui-size-2 to ui-size-7 | 1,400 |
| `std-project-split-net-size` | `epn/src/networking/delta.rs` (split in half) | net | 1,450 |
| `std-project-split-net-std` | `epn/src/networking/mod.rs` split, docs, marker | net-size | 1,200 |
| `std-project-split-sim-size-1` | `eps/src/simulation/physics/joints.rs` | sim | 1,400 |
| `std-project-split-sim-size-2` | `eps/src/simulation/physics/destruction.rs` | sim | 1,200 |
| `std-project-split-sim-size-3` | `eps/src/simulation/physics/ragdoll/mod.rs` | sim | 1,050 |
| `std-project-split-sim-size-4` | `eps/src/simulation/physics/vehicles.rs` | sim | 800 |
| `std-project-split-sim-lints` | `eps/src/`, marker; the 550-tick comment in `ep/tests/physics_destruction.rs` | sim-size-1 to sim-size-4 | 1,400 |
| `std-project-split-world-size-1` | `epw/src/world/{terrain,foliage}/service.rs` | world | 1,300 |
| `std-project-split-world-size-2` | `epw/src/world/water/service.rs` | world | 850 |
| `std-project-split-world-size-3` | `epw/src/world/streaming/partition.rs` | world | 800 |
| `std-project-split-world-lints` | `epw/src/`, marker | world-size-1 to world-size-3 | 700 |
| `std-project-split-logic-size-1` | `epl/src/gameplay/progression.rs` (split in half) | logic | 1,500 |
| `std-project-split-logic-size-2` | `epl/src/gameplay/mod.rs`, `epl/src/scripting/runtime.rs` | logic | 1,000 |
| `std-project-split-logic-lints` | `epl/src/`, marker | logic-size-1, logic-size-2 | 650 |
| `std-project-split-project-size` | `ep/src/runtime/render3d.rs`, `ep/src/acoustics/collect.rs` | logic | 1,250 |
| `std-project-split-project-lints` | `ep/src/`, marker; `ep/tests/` grouped into one binary per area (below) | project-size, and the six other lints nodes (they move or edit `ep/tests` files) | 1,300 |

38 nodes, about 41,500 counted lines (seams 4,540, extraction 4,250, size 23,550,
lints and mixed 9,150; summed from the table), above the placeholder's 15,000 guess because the Assumptions
count every split move twice. The extraction chain is serial (all six write `ep/src/lib.rs`,
`ep/Cargo.toml` and `[workspace] members`); after each extraction its crate's size
nodes run in parallel with the rest of the chain.

The two seams nodes before the docs nodes are counted bottom-up from `d873830` (moved
lines twice, edited lines as one deletion plus one addition). They are two nodes
because together they come to about 1,650, over the 1,500 cap.

`std-project-split-seams-paths`: about 600 distinct downstream item paths (a
brace-expanding rerun of the Measurements import scan) at one `use` line each, plus the
`Runtime` functions, the `scheduled_events::EventTrace` path and the `from_runtime` and
`capture` calls, about 650 lines.

`std-project-split-seams-kernel`, about 1,000 lines:

| Item | Basis | Counted lines |
| --- | --- | --- |
| Three kernel-only files | `runtime/scripts.rs:4-12` and `:53-100` (57 lines), `runtime/render.rs:1-83` (83), `runtime/scene.rs:293-418` (126), moved: 2 x 266 = 532, plus the new files' `use` headers and the `mod.rs` `mod` and `pub use` lines | 550 |
| `runtime/scheduled.rs` | the two `impl Runtime` blocks, `scheduled_events.rs:117-147` and `:196-202` (38 lines), moved: 76, plus its `use` header, the `mod` line and the import cleanup in `scheduled_events.rs`; `EventTrace` (`:148-195`) stays | 85 |
| `WorldOrigin` to the kernel | `world/coordinates/mod.rs:62-81` (20 lines) moved: 40, plus the re-export and the `simulation/navigation.rs` import | 45 |
| `RuntimeHost` | the trait with docs in `runtime/resources.rs` (about 15), `runtime/host.rs` (about 25) and its `mod` line; 13 retyped lines in `networking/mod.rs` (`:8`, `:260`, `:272`, `:284`, `:292`, `:299`, `:330`, `:332`, `:362`, `:375`, `:389`, `:411`) and `networking/settings.rs:235`, plus 2 in `scheduled_events.rs` (`capture`'s signature `:161` and its `delivered_events` call `:168`), 30 | 72 |
| Attached check to `Runtime::prepare_transition` | `services.rs:140-145` (6 lines) moved: 12, plus the call | 15 |
| Layer script and CI step | `scripts/ci/check-project-layers.sh`: layer module lists, the `use` join and allowlist loop, the `Runtime` match, the glob ban and about 45 known-violation entries (the largest existing `scripts/ci` checks, `check-typed-result.sh` and `test-count.sh`, are 78 and 111 lines without such a list), about 195; one `ci.yml` step, 5 | 200 |
| Incidental `use` edits | `transforms.rs`, `input/`, `events.rs` and area files; the kernel items keep their `crate::runtime::` paths through the `mod.rs` re-exports, so few lines change; explicit imports replacing `runtime/resources.rs`'s `use super::*;` | 35 |
| Total | | 1,002 |

This replaces an earlier figure of about 1,470 for a single seams node, which had no
per-item breakdown; its original 900-line base already covered moving kernel items out
of `scene.rs` and `render.rs`, so adding the kernel-only files to it counted that work
twice. If the layer script's known-violation list turns out much longer than 45 entries,
seams-kernel still has about 500 lines of headroom under the cap.

Terminal nodes for rewiring dependents: `std-project-split-project-lints` owns
`runtime/` (`render-pipelining-thread`'s `runtime/retained.rs`, the
`fx-particles-gpu-pools` `runtime/render3d.rs` half) and the video adapter
(`video-sprite-streams`); `std-project-split-core-lints-b` owns `particles.rs` and
`persistence` (`editor-open-project`'s user-data accessor); nodes that need the whole
split (`std-desktop-errors`, `std-editor`, `std-tooling`, `std-mcp-split`,
`std-perf-extraction-profile`, `std-errors-contract`) depend on
`std-project-split-project-lints`, which comes after the other six lints nodes.

Test layout: integration tests stay in `ep/tests`, because nearly all of them load a
project and drive `Runtime`, which lives in the top crate; only tests that call one
crate's API without `Runtime` move with that crate's lints node. To cut link time and
disk use, `std-project-split-project-lints` groups the top crate's test files into one
binary per area (`ep/tests/<area>/main.rs` with one `mod` per former file, by
`git mv`); a file-level `#![cfg(..)]` such as `text_scripting_off.rs`'s becomes a
`#[cfg(..)]` on its `mod` line.
