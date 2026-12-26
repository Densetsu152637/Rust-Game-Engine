# Farwake Engine

An experimental Rust engine for 2D and 3D desktop games. Author a scene in JSON, write gameplay in Rust, then run the same project in a window or simulate it headlessly.

[Run an example](#run-an-example) · [Build a game](docs/using-the-engine.md) · [Open the editor](docs/editor.md) · [Documentation](docs/README.md) · [Changes in v0.12](CHANGELOG-0.12.md)

[![Farwake Engine above a rising sun reflected in a still ocean beneath an aurora](docs/showcase/sunrise.jpg)](loading-screen/README.md)

**Ocean sunrise** · The [default loading-screen scene](loading-screen/ocean.wgsl) renders the sky, clouds and their reflections with WGSL. [Export the ten-second intro](loading-screen/README.md) and choose when your game plays it. Playback is optional.

| [Materials and shadows](examples/pbr-shadows/README.md) | [Desktop 2D](examples/desktop-2d/README.md) | [Programmable world](examples/programmable-world/README.md) |
| :--- | :--- | :--- |
| ![Three spheres with different highlights and shadows on a grey plane](docs/showcase/pbr-shadows.png) | ![A pixel character beside a glowing tile in the first room](docs/showcase/desktop-2d.png) | ![An orange cube suspended above a platform with blue and green cubes](docs/showcase/programmable-world.png) |
| Compare gold, rough copper and a blue dielectric under three lights. | Move between rooms, complete a quest and save your progress. | Watch gravity, animation and waypoints move three cubes. |

These are offscreen captures of the three startup scenes before the first simulation tick. The 3D captures use software Vulkan through SwiftShader.

## Run an example

From the repository root with the [prerequisites](#prerequisites) installed, run **Programmable world** without a GPU or window.

```sh
cargo run --manifest-path examples/programmable-world/Cargo.toml
```

The example clicks the HUD, advances 241 ticks and prints the score, mesh count, HUD draws and events. To try it yourself, open the window and click **ADD SCORE** or press **Tab**, then **Enter**.

```sh
cargo run --manifest-path examples/programmable-world/Cargo.toml --features desktop -- --window
```

For a smaller starting point, [First Project](examples/first-project/README.md) connects one player to a [Rust callback](examples/first-project/src/lib.rs). This run presses `move_right` on the first tick. Allow a few minutes for the initial native build.

```sh
cargo run -p engine-tooling --bin engine -- run examples/first-project/project.json --headless --ticks 120 --input move_right:0
```

## Develop a game

Start with the [game template](templates/game) and the [guide to using Farwake in your own repository](docs/using-the-engine.md). For local development, point the `engine` dependency at [the facade crate](crates/engine). APIs and asset formats may change. Check [platform support](docs/platforms.md) before choosing a target. Native desktop hosts cover Windows, Linux and macOS.

## Prerequisites

- Rust 1.99.1, pinned in `rust-toolchain.toml` (components `rustfmt` and `clippy`).
  Install it with [rustup](https://rustup.rs/); the toolchain file selects it
  automatically in this checkout.
- Windows is the locally tested desktop platform. The desktop host and portable
  editor have Windows/Linux/macOS code paths. Linux builds need the ALSA, udev and
  window-system development packages (see `.github/workflows/ci.yml` for the list
  used by CI). Linux and macOS builds and workspace tests are CI-verified: every
  job of main CI run 42558066575 (commit 69903367912e) passed, including the Linux
  and macOS workspace test jobs and the AppImage and macOS app-bundle jobs. GPU,
  audio-device and interactive window tests are ignored in CI, so interactive
  execution on real Linux and macOS hardware remains unverified. Developer ID signing and
  notarisation of the macOS app are not done. A WebAssembly compile-only
  check covers some portable libraries; it is not a game host.
- A GPU adapter is needed only for the explicitly ignored rendering tests and for
  visible runs. An audio output device is needed only for native playback.

## Build and test

```text
cargo build --workspace
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
```

Build speed settings and measurements: [Building quickly](docs/building.md).

Tests that need real hardware are `#[ignore]` and are run explicitly; see
[Testing and CI](docs/testing.md). The standalone example crates are tested with
`--manifest-path`:

```text
cargo test --manifest-path examples/first-project/Cargo.toml
cargo test --manifest-path examples/desktop-2d/Cargo.toml
cargo test --manifest-path examples/native-extension/Cargo.toml
cargo test --manifest-path examples/programmable-world/Cargo.toml
cargo test --manifest-path assets/scripts/moving_entity/Cargo.toml
```

## Using the engine

A game is a Cargo crate with an authored `project.json` next to it. The crate
exposes `configure(&mut EngineApp)`, which registers components, resources, systems
and script factories. The tooling compiler links that function with the engine into
one executable, so game code and engine code share one Rust type universe; Rust
objects never cross independently compiled library boundaries.

```rust
use engine_core::prelude::*;
use engine_project::{NativeScript, Transform, register_script};

pub fn configure(app: &mut EngineApp) -> Result<()> {
    register_script(app, "asset:player-script", |_, _| Ok(Box::new(Player)))?;
    Ok(())
}

pub struct Player;
impl NativeScript for Player {
    fn on_update(&mut self, world: &mut World, owner: Entity, dt: f32) -> engine_project::Result<()> {
        if let Some(mut transform) = world.get_mut::<Transform>(owner) {
            transform.position[0] += dt;
        }
        Ok(())
    }
}
```

See [Native game crates](docs/scripting.md) for the full contract, and
[examples/first-project](examples/first-project/README.md),
[examples/desktop-2d](examples/desktop-2d/README.md),
[examples/native-extension](examples/native-extension/README.md) and
[examples/programmable-world](examples/programmable-world/README.md), plus
[assets/scripts/moving_entity](assets/scripts/moving_entity/src/lib.rs) for real usage.

### Command line

The `engine` binary comes from the `engine-tooling` crate and provides
`platform`, `project init|validate|assets|shaders|package`, `scene inspect`, `run`, `editor`
and `mcp`. Run it with `cargo run -p engine-tooling --bin engine -- <command>`.
The command surface and its JSON results are documented in
[Project commands](docs/commands.md). Compiling a game generation invokes Cargo,
so a first run can take minutes. `platform --target web` reports which host
capabilities are missing.

## Feature scope

Scenes support local TRS hierarchies, versioned custom component schemas, native
callbacks and transactional prefab cloning through the same model used by the
editor and MCP. Authored physics, animation and navigation run before extraction.
Retained game UI supplies layout, controls, clipping, focus and callback events.

The [3D renderer](docs/rendering3d.md) supports metallic-roughness materials,
custom WGSL, HDR rendering and [per-light shadows](docs/rendering-lights.md).
See [pose graphs](docs/animation-graph.md) for character animation and
[Navigation](docs/navigation.md) for finding paths across a scene. Games can
add [crowd steering and obstacle carving](docs/ai-crowds.md) at runtime.

[Multiplayer](docs/networking.md) includes a server-authoritative snapshot
protocol. Games integrate [prediction and rollback](docs/networking-prediction.md)
explicitly and handle transport for the resulting messages.

The optional `engine-dlss` crate provides
[DLSS Super Resolution and Frame Generation](docs/dlss.md) for desktop Vulkan.
For hardware ray-traced scenes, [desktop Ray Reconstruction](docs/desktop-ray-reconstruction.md)
combines denoising and upscaling using the [DLSSD adapter](docs/dlss-rr.md).
DLSS 5 neural rendering remains unavailable.

## Architecture

Simulation runs on a standalone
[Bevy ECS](https://docs.rs/bevy_ecs/) world with explicit, graph-scheduled systems.
The desktop host uses [winit](https://docs.rs/winit/) and [wgpu](https://docs.rs/wgpu/),
and audio uses [CPAL](https://docs.rs/cpal/) with [Hound](https://docs.rs/hound/).
Games are ordinary external Rust crates that the engine compiles on demand, together
with the engine itself, into a native executable generation.

See [Architecture](docs/architecture.md#design-decisions) for the design decisions.

Keyboard, mouse/trackpad and controller actions support remapping. Native games
can inject custom peripheral adapters, including accessibility devices, and offer
hold/toggle actions. OS-emulating devices use the standard input paths. Proprietary
protocols need an adapter. See [Custom and accessible input](docs/custom-input.md).

## Workspace layout

| Path | Purpose |
| --- | --- |
| `crates/engine-ecs` | ECS layer: Bevy ECS and glam re-exports, `Current`/`Next`/`Buffered` values, change-driven render-world extraction |
| `crates/engine-log` | `tracing`-based logging: stderr-only subscriber, `ENGINE_LOG` filtering, bounded queryable `LogHistory` |
| `crates/engine-core` | `EngineApp`: simulation and render worlds, lifecycle, fixed ticks, graph scheduling, measured CPU profiles (re-exports `engine-ecs`) |
| `crates/engine-render` | GPU-free graphics adapter interface: `RenderBackend`, `RenderDevice`, `RenderCommandBuffer`, WGSL validation, recording test backend |
| `crates/engine-render-wgpu` | The wgpu backend: `GpuContext`, offscreen targets, Vulkan/DX12/Metal/GL selection |
| `crates/engine-assets` | Bounded glTF/GLB import, dependency fingerprints and typed generational asset ownership |
| `crates/engine-physics` | Rapier 2D/3D bodies, contacts, sensors, queries, fixed/revolute joints and impulses |
| `crates/engine-animation` | Skeletal poses, clip playback, crossfades, events and CPU skinning |
| `crates/engine-navigation` | Bounded layered polygon NavMesh baking and pathfinding, weighted-grid/graph searches and waypoint following |
| `crates/engine-text` | CPU text engine: font library with script/language fallback, shaping, bidi, line breaking, rich-text markup, caret geometry, coverage/SDF glyph atlases and a glyph WGSL shader |
| `crates/engine-ui-render` | Game-UI render features on the render extension API: SDF text (Overlay), depth-tested world panels and world text (Transparent) and the colour-vision filter (PostProcess) |
| `crates/engine-locale` | Localization: Project Fluent string tables with plural/gender selection, locale fallback and negotiation, runtime language switch, missing-translation reports, per-locale fonts/assets and pseudo-localization |
| `crates/engine-network` | Opt-in authoritative sessions over mutual-TLS 1.3 (or explicit plaintext trusted-LAN TCP), ownership-checked input, snapshots and interpolation |
| `crates/engine-platform` | Explicit host capabilities, unsupported-host errors and native package host metadata |
| `crates/engine-project-core` | Core layer of `engine-project` (schema, catalog, authored components, content, persistence, events, runtime kernel); use it through `engine-project` |
| `crates/engine-project-ui` | Game UI layer of `engine-project` (interaction, styling, binding, text shaping, accessibility, captions, localization, remapping, world text); use it through `engine-project` |
| `crates/engine-project-net` | Networking layer of `engine-project` (sessions, replication, remote calls, lag compensation, voice); use it through `engine-project` |
| `crates/engine-project-sim` | Simulation layer of `engine-project` (physics, animation, mesh deformation, navigation, crowds); use it through `engine-project` |
| `crates/engine-project-world` | World layer of `engine-project` (terrain, foliage, water, streaming, procedural content, large-world coordinates, tilemaps, cinematic sequencer); use it through `engine-project` |
| `crates/engine-project-logic` | Game logic layer of `engine-project` (AI, gameplay abilities and progression, script hosts); use it through `engine-project` |
| `crates/engine-project` | Authored schemas and typed component catalog, hierarchy, callbacks, simulation/network/UI adapters, runtime snapshots, persistence and transactional scene/prefab editing |
| `crates/engine-desktop` | Main-thread winit host, 2D sprites and depth-tested 3D scenes, materials/custom WGSL, input, headless runner and native render passes |
| `crates/engine-dlss` | Optional NVIDIA NGX/Vulkan adapters for DLSS Super Resolution, Frame Generation and Ray Reconstruction |
| `crates/engine-audio` | PCM clips, deterministic stereo mixer, spatial sources, binaural/reverb/Doppler acoustic DSP, CPAL device output |
| `crates/engine-acoustics` | Acoustic world (BVH, 2D proxy, materials, rooms), CPU ray-traced propagation, reverb fitting and the propagation service |
| `crates/engine-acoustics-gpu` | Hardware ray-query and compute GPU tiers of the propagation backend, with self-tests and fallback |
| `crates/engine-bvh` | Shared home of the deterministic BVH, ray tests and random streams of the CPU ray tracers |
| `crates/engine-lightmap` | Offline CPU lightmap baker for static meshes, used by `engine-tooling` only; its README states what works |
| `crates/engine-graph` | Shared node-graph document model (nodes, typed ports, edges, variables), per-kind node registries, bounded validation with stable codes and pure atomic edit operations |
| `crates/engine-ai` | Pure AI runtimes: behavior trees (composites, decorators with observer aborts, services, native tasks) over a typed blackboard, compiled from `engine-graph` documents |
| `crates/engine-editor` | Portable egui/eframe scene editor, real rendered viewport, shared `EditorController` and isolated Cargo-backed play; retained Win32 smoke controls |
| `crates/engine-mcp` | MCP stdio server for agents: project/scene/asset/file read tools, `--allow-write` scene and file edits, `project://` resources, and a `ToolProvider` for the CLI's `--allow-exec` build/run/screenshot tools |
| `crates/engine` | Facade crate: one Cargo dependency for games, re-exporting the public API with forwarded features and a prelude |
| `crates/engine-tooling` | Native Rust compiler/launcher, generation management, asset index, shader import, packaging and the `engine` command-line tool |
| `templates/game` | Versioned game template: manifest, startup scene and a minimal game crate depending on `engine` by git tag |
| `examples/first-project` | Minimal authored project with a game crate and lifecycle fixtures |
| `examples/desktop-2d` | 2D desktop synthetic lab: sprites, text, collision, rooms, audio, saves |
| `examples/native-extension` | Custom components, systems and a custom wgpu render pass |
| `examples/programmable-world` | Authored 3D scene, retained HUD, typed callbacks, physics, animation and navigation; GPU-free default and optional window |
| `examples/pbr-shadows` | Data-only authored project (no Cargo crate) with PBR spheres and a directional shadow, run by `cargo run -p engine-desktop --example pbr_shadows` |
| `examples/acoustics-showcase` | Data-only authored project (no Cargo crate) with a 3D room and a 2D proxy scene for spatial audio and acoustics, validated in CI |
| `assets/scripts/moving_entity` | Smallest script crate: one entity advanced along +X |
| `docs/` | Documentation, starting at [docs/README.md](docs/README.md) |
| `scripts/ci/` | Helper scripts used by the CI workflow |

The `crates/*` directories form the root Cargo workspace. Each Cargo example under
`examples/` and `assets/scripts/moving_entity` is its own workspace root (an empty
`[workspace]` table), so the engine workspace never builds them and their
`Cargo.lock` and `target` directories are local and ignored. `examples/pbr-shadows`
is a data project run through the workspace `engine-desktop` example, so the
workspace tests, clippy and example build cover it.

## Documentation

Start at the [documentation index](docs/README.md). Architecture and the ECS
scheduling model are in [Architecture](docs/architecture.md).

## License

AGPL + No AI License; see [LICENSE](LICENSE).
