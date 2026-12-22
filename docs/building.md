# Building quickly on Windows

Measured on an i7-13700KF (24 threads), 64 GB RAM, 7.5 GB pagefile, Windows 11,
rustc 1.99.1 msvc, with other agents building at the same time (3 to 8 rustc and
2 to 6 link processes were running during most runs, so absolute numbers are noisy
and only the large differences are meaningful). Raw logs were kept outside the repo.

## Prerequisites per OS

All three need the Rust toolchain pinned in `rust-toolchain.toml` (installed with
rustup). The commands below are the ones CI runs; the job names are from main CI run
42558066575 (`.github/workflows/ci.yml`), where every job passed.

- Windows: the MSVC C++ build tools and Git for Windows Bash (CI jobs "Format and
  Clippy (Windows)" and "Workspace tests (Windows)", which run on the
  `windows-2025-vs2026` image).
- Linux (Debian/Ubuntu): install the system packages with the command from the
  "Install system packages" step of the "Workspace tests (Linux)" job
  (`ubuntu-24.04`), then build and test:

  ```text
  sudo apt-get update
  sudo apt-get install --no-install-recommends -y \
    pkg-config libasound2-dev libudev-dev libxkbcommon-dev libwayland-dev \
    libx11-dev libxcursor-dev libxi-dev libxrandr-dev libxcb1-dev
  cargo test --workspace --locked --no-fail-fast
  ```

  The AppImage job additionally installs `desktop-file-utils`.
- macOS: the Xcode command-line developer tools. The "Workspace tests (macOS)" job
  (`macos-26` runner image) runs `cargo test --workspace --locked --no-fail-fast`
  with only the toolchain installed by `scripts/ci/install-toolchain.sh` and the
  runner's preinstalled developer tools; no Homebrew packages are installed. The
  `xcode-select --install` command itself is not run in CI, so it is not verified
  here. A universal `.app` also needs both Apple Rust targets (the "Install both
  Apple Rust targets" step of the "App bundle (macOS)" job).

A build needs nothing but Cargo and the tools above. The one exception, approved by the
project owner, is optional and only for Windows packages: `dxcompiler.dll`, Microsoft's
prebuilt shader compiler, which the package step takes from a pinned release archive
([DX12 shader compiler](decisions/dx12-shader-compiler.md)). It is not in the repository
and no build downloads it. A developer build has no such file beside its executable, so
DX12 compiles shaders with FXC and the first window can take more than half a minute;
Vulkan, the usual choice, is not affected. To develop on DX12 with DXC, run
`scripts/package/fetch-dxc.sh <dir>`, unpack the archive it prints and copy
`bin/x64/dxcompiler.dll` beside the executable that opens the window.

CI verifies builds and tests on all three. It does not verify interactive execution
(window, GPU, audio device) on real Linux or macOS hardware.

## Settings kept in the repo

- `Cargo.toml`: `[profile.dev] debug = "line-tables-only"` and
  `[profile.dev.package."*"] debug = false`. Backtraces keep file and line numbers
  only in workspace crates; dependency frames show function names only.
  Debugger variable inspection is reduced in workspace crates and absent for
  dependencies. The profile settings apply on all OSes but were measured on Windows
  only.
- `Cargo.toml`: `opt-level = 3` in the dev profile for `engine-bvh` and `engine-lightmap`,
  because an unoptimised lightmap bake is too slow to test. Its effect on build time has not
  been measured. The same for `uvunwrap`, which `engine project unwrap-uv2` uses.
- `.cargo/config.toml`: `linker = "rust-lld"` for `x86_64-pc-windows-msvc`. rust-lld
  ships with the pinned toolchain. All 57 crates' test binaries (including
  CMake-built native dependencies) linked with it, and an ignored GPU suite passed. The DLSS NGX static link (`engine-dlss` feature
  `ngx-vulkan` with `NGX_SDK_DIR`) is unverified under rust-lld because no SDK was
  available; use the override in the rollback section if it fails.
- `.cargo/config.toml`: `rustflags = ["-C", "target-cpu=x86-64-v3"]` for the three
  x86_64 triples (the shipping CPU baseline; see
  [Platforms](platforms.md#cpu-requirement-x86-64-v3)). Do not set `RUSTFLAGS` for
  everyday builds: it replaces these rustflags, drops the baseline, fails the
  `engine-cpu` guard test `baseline_is_x86_64_v3` and rebuilds everything. Pass
  one-off flags with `cargo --config` instead, which adds to them (an empty array
  there removes nothing), or build the
  value with `scripts/ci/rustflags.sh`. Building on an x86_64 host therefore needs an
  AVX2/FMA CPU too: build scripts and proc-macros get the host rustflags and run on
  the build machine (workarounds in
  [Platforms](platforms.md#cpu-requirement-x86-64-v3)).

## Machine-local recommendations (not in the repo)

- Every checkout or worktree builds in its own target directory on the F: SSD:
  set `CARGO_TARGET_DIR=F:/Build-Targets/<checkout-or-task-id>`. Never share one
  target directory between checkouts (stale dependency metadata was observed when
  `main` and an integration checkout shared one; see node `pending-gate` in the
  [engine roadmap](plans/engine-roadmap.md)). On this machine `D:` is a hard disk.
- Cap jobs at about 12 (`[build] jobs = 12` in `~/.cargo/config.toml`). Workspace
  test builds can exhaust the Windows commit limit (paging file 7.5 GB): rustc
  aborts with "memory allocation failed" or "paging file is too small".
- Suggested, not measured: a Windows Defender exclusion for the target
  directories and `~/.cargo`. This is a user decision.

## Results

Cold `cargo build --workspace --tests`, SSD target dir. The 497 s to 195 s gain is
confounded by memory pressure: default runs had about 0.08 GB free commit memory.

| Settings | Jobs | Time | Lowest free commit memory |
|---|---|---|---|
| default | 24 | failed after 141 s (out of memory) | exhausted |
| default | 8 | 499 s | 0.09 GB |
| default | 12 | 497 s | 0.07 GB |
| debug settings | 8 | 255 s | 14.5 GB |
| debug settings | 12 | 195 s | 7.9 GB |
| debug settings | 16 | 197 s | 0.9 GB |
| debug settings | 24 | 206 s | 0.4 GB |
| debug settings + rust-lld | 12 | 183 s | 12.1 GB |

`-p engine-desktop --tests`, jobs 12, SSD target dir. Cold build, then three
rebuilds after appending a comment to `crates/engine-render-pipeline/src/lib.rs`
(seconds):

| Settings | Cold | Incremental rebuilds |
|---|---|---|
| default (A) | 163, 141 | 130, 167, 149 / 158, 163, 141 |
| debug settings (B) | 178, 163 | 17, 17, 17 / 18, 17, 17 |
| debug settings + rust-lld (C, kept) | 86, 84, 93 | 14, 14, 14 / 14, 14, 14 / 13, 14, 14 |

Rounds were interleaved A, B, C, A, B, C. Cold engine-desktop builds are not
faster from the debug settings alone (163 to 178 against 141 to 163, within noise);
the gain there comes from rust-lld and from the full-workspace and incremental cases.

Target directory drive, settings C: SSD cold 84 to 93 s and incremental 14 s;
hard disk (`D:`) cold 393 s and incremental 122 to 150 s.

## Rejected

- Dependencies at `opt-level = 1`: cold 144 s against 84 to 93 s (slower); the
  incremental rebuild was 11.6 s against 14 s. Not kept because the cold build
  regressed.
- `split-debuginfo = "unpacked"`: cold 82 s, incremental 14 s; no change.
- sccache 0.19.0, as first tried: 0 Rust hits across the two cold builds
  (cumulative stats, 630 compilations), second build 90 s against 84 to 93 s without
  it. Weak evidence: those runs had out-of-memory rustc crashes. Retried on a quiet
  machine, see "sccache follow-up".
- Jobs above 12: no speedup, and free commit memory drops close to zero.

## sccache follow-up (opt-in)

sccache hashes `CARGO_*` environment variables, so `CARGO_TARGET_DIR` (and
`CARGO_BUILD_TARGET_DIR`) made every Rust compilation differ between worktrees:
0 hits with the env var, 245 Rust hits with `--target-dir` instead. Two cold
`-p engine-desktop --tests` builds in different SSD target dirs, jobs 12: 87 s
(empty cache), then 71 s (one sample each; an uncached cold build is 84 to 93 s).
The gain is modest because workspace crates (incremental), build scripts and links
are not cached. Opt-in recipe, per shell, not enabled by default:

```text
export RUSTC_WRAPPER=<path>/sccache.exe SCCACHE_DIR=<fast drive>/sccache-cache
unset CARGO_TARGET_DIR
cargo build --target-dir F:/Build-Targets/<checkout-or-task-id> ...
```

## Other checks

Under the kept settings: `cargo build --release -p engine-desktop` succeeded
(181 s, rc 0). `cargo test --no-run` succeeded for `examples/desktop-2d`,
`first-project`, `native-extension`, `programmable-world` and
`assets/scripts/moving_entity` (these use `.cargo/config.toml` but not the root
`[profile.dev]`). `acoustics-showcase` and `pbr-shadows` contain no Cargo manifest.

## Rollback

Remove the `[profile.dev*]` tables from `Cargo.toml` and/or delete
`.cargo/config.toml`. To use the MSVC linker for one command:
`CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=link.exe` or
`cargo --config "target.x86_64-pc-windows-msvc.linker='link.exe'" ...`.
