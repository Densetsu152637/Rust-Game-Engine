# Platforms and host boundaries

Cargo remains the compiler and dependency manager. The simulation/ECS and
backend-neutral rendering libraries are separated from native window, audio,
controller, compiler and editor hosts.

```text
cargo run -p engine-tooling -- platform
cargo run -p engine-tooling -- platform --target web --format json
```

The `platform` command returns the actual host platform and architecture plus
capability records. `--target` filters the report; it does not select a Cargo
cross-compilation target or enable a missing host. Names are `windows`, `linux`,
`macos`, `android`, `ios`, `web`, and `unknown`; other names are usage errors.

| Target | Implemented host paths | Validation boundary |
| --- | --- | --- |
| Windows | Native window/GPU, audio, gamepad, directory packaging, CPU profiling | Windows CI; real devices require separate tests |
| Linux | Native window/GPU, ALSA audio, gamepad, directory packaging, CPU profiling | Linux CI (build, workspace tests, AppImage smoke test); system development packages required; interactive hardware is not verified |
| macOS | Native window/GPU, audio, gamepad, directory and `.app` bundle packaging, CPU profiling | Native macOS CI (build, workspace tests, `.app` bundle smoke test); interactive hardware is not verified; Developer ID signing and notarisation are not done |
| WebAssembly | Compile check of core, ECS, backend-neutral render and platform libraries | No browser game host, browser input/audio bridge, or web package |
| Android / iOS | No complete application host | Lifecycle, device services, platform SDK build and store packaging missing |
| Console / other | No implemented host | Requires platform access/SDK and host integration; no console support claim |

`engine-platform::HostPlatform::current()` is selected by Rust target cfg.
`capabilities()` reports implemented code paths and limitations, not detected
hardware, an installed SDK, or proof that a specific machine can open a device.
`require(Capability)` rejects missing hosts with a structured
`UnsupportedCapability` carrying the target, capability and reason. The editor
is documented separately in [editor.md](editor.md); this report does not claim
editor controls or certification for any platform.

## CPU requirement (x86-64-v3)

x86_64 builds (Windows, Linux and the Intel slice of macOS) require an
[x86-64-v3](https://en.wikipedia.org/wiki/X86-64#Microarchitecture_levels) CPU: AVX,
AVX2, FMA, BMI1/2, F16C and MOVBE, so the compiler can vectorize engine and game code.
That is Intel Core from Haswell (2013) and AMD from Excavator (2015) and Zen; many
Intel Pentium, Celeron and Atom parts before Alder Lake-N, and Sandy/Ivy Bridge, lack
it. AVX-512 is not required (Intel hybrid consumer chips disable it). aarch64 (Apple
silicon, NEON) and `wasm32` builds are unaffected.

Building on an x86_64 host needs an x86-64-v3 CPU as well: without `--target`, Cargo
applies the host's `[target.<triple>] rustflags` to build scripts and proc-macros, which
then run on the build machine. On an older x86_64 machine, build with an explicit
`--target` from a different host, or override the CPU target locally. Cargo joins
array values from every config source (`--config` included) instead of replacing them,
so `--config 'target.<triple>.rustflags=[]'` keeps `-C target-cpu=x86-64-v3`, and
`--config 'build.rustflags=...'` is ignored while `target.<triple>.rustflags` is set.
Two overrides work:

- Append a later `target-cpu`; rustc applies the last one:
  `cargo --config 'target.x86_64-pc-windows-msvc.rustflags=["-C", "target-cpu=x86-64"]'`
  (with the host's triple).
- Set `RUSTFLAGS` to an empty value (`RUSTFLAGS= cargo build`). Set but empty, it
  still replaces all config rustflags.

Either build lacks the baseline and fails `baseline_is_x86_64_v3`.

Where the flag comes from:

- `.cargo/config.toml` gives `x86_64-pc-windows-msvc`, `x86_64-unknown-linux-gnu` and
  `x86_64-apple-darwin` `rustflags = ["-C", "target-cpu=x86-64-v3"]`, so every build in
  this repository (workspace, standalone examples) uses it.
- `templates/game/.cargo/config.toml` carries the same three entries, so a game created
  from the template and built with plain `cargo build` uses it too.
- `engine run`, editor play and `engine project package` pass
  `--config 'target.<triple>.rustflags=["-C", "target-cpu=x86-64-v3"]'` to Cargo for
  each of the three triples, so generations and packages of projects created before the
  template had the file agree.

A `RUSTFLAGS` (or `CARGO_ENCODED_RUSTFLAGS`) environment variable replaces all
config rustflags, both routes above included, and the build silently loses the
baseline. CI therefore never sets `RUSTFLAGS` directly: scripts that need it build it
with `scripts/ci/rustflags.sh`, which adds `-C target-cpu=x86-64-v3` back on x86_64
hosts. The `engine-cpu` guard test `baseline_is_x86_64_v3` asserts
`target_feature = "avx2"` and `"fma"` and runs in every CI job that builds x86_64
(including the AppImage job and, under Rosetta, the macOS App bundle job for
`x86_64-apple-darwin`), so an override fails CI. To check a build by hand:

```text
cargo rustc -p engine-core --release -- --print cfg
```

lists `target_feature="avx2"` and `target_feature="fma"` on an x86_64 host.

Start-up check: `engine_cpu::require_cpu_baseline()` is the first statement of the
generated runtime `main` and the `engine` CLI `main`. On a CPU without AVX2 or FMA it
prints `error: this CPU does not support AVX2/FMA, required by this game (missing:
...)` and exits with status 1. The `engine-desktop` runner entry (`run_with_services`,
which `run` and `run_with_wgpu_backends` call) starts with
`engine_cpu::check_cpu_baseline()?` instead, for embedders with their own `main`: it
returns a `CpuBaselineError` with the same text rather than exiting, and builds that
error with ordinary (allocating) code, so the scalar, allocation-free failure path
described below applies to `require_cpu_baseline` only. Both read CPUID directly,
because `is_x86_feature_detected!` folds to `true` for features the build enables.

Residual risk: compiler-vectorized code that runs before `main` (static initializers,
the Rust runtime start-up, dynamic-library constructors) can still fault with an
illegal instruction on such a CPU before the message appears. The check is itself
compiled for the baseline, so it is best-effort: it is kept scalar and
allocation-free (CPUID, one of three static messages written with a single standard
library `write_all`, then `process::exit`), but the compiler may still use VEX
encodings there. Packages ship
`run.cmd`/`run.sh` and the runtime executable only, with no separately compiled
launcher that could check first. A binary built with a `RUSTFLAGS` override lacks the
baseline instead; the start-up check then still runs but guards nothing.

macOS: the x86_64 slice of the universal `.app` targets Intel Macs with AVX2. On Apple
silicon macOS runs the native arm64 slice. Under Rosetta the x86_64 slice is not
supported: on CI's `macos-26` runner Rosetta does not report AVX2/FMA (CPUID and
`sysctl hw.optional.avx2_0`), so the slice's start-up check refuses to run. The App
bundle job checks that Rosetta is present (`arch -x86_64 /usr/bin/true`), runs the
`engine-cpu` guard test `baseline_is_x86_64_v3` for `x86_64-apple-darwin` (a
compile-time check of the flags), and its smoke test runs the packaged x86_64 slice
under Rosetta: headless when Rosetta reports AVX2, otherwise asserting the start-up
check's clear refusal instead of an illegal-instruction fault.

## Native packages

`project package` validates that this is a supported desktop packaging host before
writing output. Packages record `package-host.json` (schema 1) with the packaging
host, architecture, native runtime filename and launcher. `PACKAGE.txt` names the
actual host launcher and makes the native binary boundary explicit. The existing
two launcher scripts are retained for compatibility with package consumers, but
the presence of both does not make the executable cross-platform.

The CLI builds for its host. `package_project` also accepts an externally supplied
`BuildArtifact`; it checks the executable exists but does not inspect its binary
ABI. `package-host.json` describes the packager, not verified executable
provenance. Callers supplying cross-built artifacts must verify their ABI and
deploy them through a target-specific packaging workflow. There are no installers,
macOS notarization, DMG images, mobile store bundles, or console packages. A macOS
`.app` bundle (`--format app`, universal, ad-hoc or identity signed) is built on a macOS
host only; see [desktop-packaging.md](desktop-packaging.md#macos-app-bundle).

## CI and local checks

Desktop work targets Windows, Linux and macOS. Each has a native workspace test
job. Linux and macOS also compile the standalone desktop examples, including the
optional `programmable-world` window feature. Windows runs the example tests and
lint jobs. Build with the pinned Rust toolchain and the native host linker (on Windows MSVC,
`.cargo/config.toml` selects `rust-lld`; see [Building quickly](building.md) for the
`link.exe` override):

```text
cargo build --workspace --locked
cargo test --workspace --locked
bash scripts/ci/check-desktop-examples.sh
```

On Windows, use the MSVC C++ build tools and Git for Windows Bash for the script.
On macOS, use the Xcode command-line developer tools. On Debian/Ubuntu Linux,
install `pkg-config`, `libasound2-dev`, `libudev-dev`, `libxkbcommon-dev`,
`libwayland-dev`, `libx11-dev`, `libxcursor-dev`, `libxi-dev`, `libxrandr-dev` and
`libxcb1-dev`, as the native CI job does. A graphical session and working native
devices are required only for interactive/device checks.

Player data lives under the OS user-data directory, in a `CPPGameEngine` folder:
`%LOCALAPPDATA%` on Windows, `~/Library/Application Support` on macOS,
`$XDG_DATA_HOME` or `~/.local/share` on Linux (details in
[desktop-services.md](desktop-services.md)). A packaged runtime started without a
project argument loads `game/project.json` beside the executable, or
`../Resources/game/project.json` inside a macOS `<X>.app/Contents/MacOS/<exe>`
bundle, and `ENGINE_RESOLVE_ONLY=1` prints that resolved path and exits without
opening a window ([desktop-packaging.md](desktop-packaging.md)). FFmpeg is never
bundled; see [video.md](video.md) for where it is looked up.

Player persistence accepts macOS's standard `/var` and `/tmp` aliases after
checking their targets, while continuing to reject arbitrary symlinks in data
paths. See [desktop-services.md](desktop-services.md) for that boundary.

The existing `wasm32-unknown-unknown` portable-library compile check is retained:

```text
rustup target add wasm32-unknown-unknown
cargo check --locked --target wasm32-unknown-unknown -p engine-core -p engine-ecs -p engine-render -p engine-platform
```

Compilation does not establish a runnable browser host. Rust's minimal
[WebAssembly target](https://doc.rust-lang.org/rustc/platform-support/wasm32-unknown-unknown.html)
does not provide ordinary OS filesystem/thread services. GPU, audio device and
interactive window tests remain explicitly ignored in ordinary CI; see
[testing.md](testing.md). Linux and macOS builds and workspace tests are verified on their own
runners (main CI run 42558066575, all jobs passed), not inferred from a Windows build.
Interactive execution (window, GPU, audio device) on real
Linux and macOS hardware remains unverified.
