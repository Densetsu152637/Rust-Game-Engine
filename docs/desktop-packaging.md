# Desktop runtime packages

> Packaging is implemented by `engine-tooling` (`packaging::package`, with
> `artifacts::package_project` as the directory-format shortcut) and tested by its
> `tests/artifacts.rs` and `tests/runtime_pipeline.rs`.

`engine project package <manifest> <destination> [--profile release|dev] [--format dir|zip|tar.gz|appimage|app|steam-depot] [--bundle-id reverse.dns] [--depot-id n]`
compiles the project's Rust gameplay crate with the engine into a native generation
and exports a self-contained package that needs neither Cargo nor the source
checkout to run.

## Formats

`--format` selects how the package is delivered; `--format json` remains the global
output option and is not a package format.

| Format | `<destination>` | Result |
| --- | --- | --- |
| `dir` (default) | a new directory | the layout below, unchanged |
| `zip` | a new archive file | deflate zip with one top-level folder |
| `tar.gz` | a new archive file | gzip-compressed tar with one top-level folder |
| `appimage` | a new `.AppImage` file | Linux AppImage of the layout below (Linux host with `appimagetool` only; see [AppImage](#appimage)) |
| `app` | a new `<Name>.app` directory | macOS application bundle of the layout below, universal and signed (macOS host only; see [macOS app bundle](#macos-app-bundle)) |
| `steam-depot` | a new directory | SteamPipe layout for the host platform: `content/<platform>/`, `scripts/*.vdf`, `README.txt` (Steam-backend tooling and a `steam` manifest block only; see [Steam variant](#steam-variant)) |

The destination is the path of the thing created and must not exist (an existing
file or directory is refused with `tooling.destination.exists`, and a failed export
publishes nothing). An archive's top-level folder is the destination file name
without its `.zip` or `.tar.gz` suffix: `dist/mygame-1.0.tar.gz` unpacks to
`mygame-1.0/`, holding the layout below; a name that would leave `.` or `..` as
that folder (such as `...zip`) is refused with `tooling.destination.invalid`. Archives are built from the same staged
directory, so every format has identical content. Inside an archive directories and
the `runtime[.exe]` and `run.sh` files are mode 0755 and all other files 0644; the
mode is written into both formats (zip entries are marked as created on Unix), so
`tar -xzf` and `unzip` on Linux and macOS keep the executable bit even for an
archive built on Windows. Entries are sorted by path with a fixed 2020-01-01 UTC
modification time and no owner, so packaging the same input twice gives the same
archive bytes. `PACKAGE.txt` names the archive format.

```text
engine project package game/project.json dist/mygame.tar.gz --format tar.gz
tar -xzf dist/mygame.tar.gz -C /opt
/opt/mygame/runtime --headless --ticks 3      # finds game/project.json beside itself
/opt/mygame/run.sh --headless --ticks 3
```

```text
my-package/
  runtime[.exe]           compiled engine + game executable
  game/                   project content copied from the project root (project.json at top)
  dxcompiler.dll          DX12 shader compiler (Windows, see below)
  licenses/               engine-LICENSE, runtime-Cargo.lock, per-dependency notices,
                          dependencies.json inventory
  generation.json         generation number, fingerprint and build metadata
  run.cmd, run.sh         launchers
  PACKAGE.txt             generation, fingerprint and launch notes
```

With an archive format the same tree sits inside the archive's top-level folder.

- **Runtime layout lookup.** Started with no project argument (or with only
  options), the runtime loads `game/project.json` beside its executable, then,
  when the executable is `<X>.app/Contents/MacOS/<exe>`, `../Resources/game/project.json`
  (macOS app-bundle layout). A project argument as the first argument keeps its
  current meaning. With neither layout present the run fails with the usual
  `command.arguments` diagnostic naming the searched paths. Setting
  `ENGINE_RESOLVE_ONLY=1` makes the runtime print the resolved absolute
  `project.json` path to stdout and exit 0 without a window, GPU or Steam session,
  or exit 3 with a message on stderr when nothing resolves. FFmpeg is not bundled; a
  host that builds its video tools with `DecoderTools::discover()` searches an
  optional `tools/` folder next to the executable (or the bundle's
  `Resources/tools`) before `PATH`. The runtime does not do this itself; see
  [video.md](video.md).
- **Launching.** The runtime can be started directly with no arguments (or only
  options such as `--headless --ticks 3`): it loads the `game/project.json` beside
  itself. `run.cmd` and `run.sh` remain the documented launchers.
- **Launchers.** `run.cmd` and `run.sh` derive the package directory from their own
  location and pass `game/project.json` to the runtime, forwarding caller
  arguments, so `run.cmd --headless --ticks 120` works from any working directory
  and preserves the runtime's exit status.
- **Shaders.** Shaders are WGSL assets validated during `project shaders` and
  compiled by the GPU driver at run time; there are no precompiled shader binaries to
  package. Built-in engine shaders are compiled into the executable. A Windows package
  can carry the compiler that DX12 needs; see
  [DX12 shader compiler](#dx12-shader-compiler).
- **Licenses.** The engine `LICENSE` must exist in the engine checkout or packaging
  fails. The resolved `Cargo.lock` of the generation is included, and for every
  dependency in the build's Cargo metadata the license and notice files found at its
  package root are copied under `licenses/<name>-<version>/` and listed (with the
  declared license expression and whether the package is local) in
  `licenses/dependencies.json`. Projects remain responsible for their own content
  and asset licenses.
- **CPU requirement.** x86_64 packages (Windows, Linux and the Intel slice of the
  macOS bundle) are compiled for x86-64-v3 and need a CPU with AVX2 and FMA. The
  runtime checks this as the first statement of `main` and exits with status 1 and
  `error: this CPU does not support AVX2/FMA, required by this game` otherwise. Code
  that runs before `main` (static initializers, Rust runtime start-up, dynamic-library
  constructors) can still fault with an illegal instruction first: the package ships
  `run.cmd`/`run.sh` and the runtime, with no separately compiled launcher. The Intel
  slice of a universal `.app` is not supported under Rosetta, which does not report
  AVX2/FMA on CI's runner; its start-up check refuses there (the arm64 slice is
  unaffected). Packaging passes
  the flag to Cargo itself; a `RUSTFLAGS` environment variable overrides it and yields
  a package without the baseline. See
  [Platforms](platforms.md#cpu-requirement-x86-64-v3).
- **Player data.** Saves and settings live in the user-data profile, never in the
  package; `--user-data <dir>` selects another root. See
  [Audio and persistence](desktop-services.md).
- **Safety.** The destination must not exist and must not overlap authored source
  (generated `build`, `dist`, `release` or `.derived` directories under the project
  are allowed). Content is copied into a staging directory in the destination's
  parent and renamed into place, so a failed export publishes nothing. Source
  symlinks are not followed and cause the export to fail. The export boundary is for
  trusted host directories, not a sandbox against another process racing file system
  entries.

## DX12 shader compiler

On DX12 the runtime compiles its shaders with `dxcompiler.dll` (Microsoft's DXC) when the
file is beside the executable. Without it, it uses the FXC of Windows, and the first
window can take more than half a minute. Cargo cannot supply the file, so packaging on
Windows takes it from Microsoft's release archive
([decision](decisions/dx12-shader-compiler.md)):

```text
export ENGINE_DXC_ARCHIVE=$(bash scripts/package/fetch-dxc.sh <dir>)
engine project package game/project.json dist/mygame.zip --format zip
```

`ENGINE_DXC_ARCHIVE` names the archive. `engine` never downloads it.

- **Set:** `dir`, `zip`, `tar.gz` and `steam-depot` packages made on Windows get
  `dxcompiler.dll` for the host architecture (x86_64 or aarch64) next to `runtime.exe`,
  and `licenses/DirectXShaderCompiler/` with the
  [licences and notices](#licences-of-the-dx12-shader-compiler). The result JSON has a
  `dxc` object. `dxil.dll` is not packaged.
- **Set to a wrong file:** packaging stops before the game is compiled. The archive must
  be release v1.10.2611, `dxc_2026_11_26.zip`, with SHA-256
  `c3a3a2ae487b80907671eb2b141749a875fe316f50de228d1bf20eb96374f113`; any other content is
  `tooling.dxc.checksum_mismatch`. `tooling.dxc.archive_invalid` is a file that cannot be
  read, lacks the library or its licence, or has two entries with one name,
  `tooling.dxc.notice_invalid` a licence or notice that is empty, larger than 1 MiB or
  there twice, and
  `tooling.dxc.platform_unsupported` an architecture without a library.
- **Unset:** the package is complete but has no DXC. `engine` logs a warning.

The variable has no effect on Linux and macOS. The release workflow sets it in both
Windows jobs. The licence obligation applies to whoever distributes the package: keep
`licenses/DirectXShaderCompiler/` with the library.

### Licences of the DX12 shader compiler

The archive of v1.10.2611 has three licence files at the top level and no notices for the
third-party code inside `dxcompiler.dll`. The missing texts are in
`crates/engine-tooling/src/packaging/dxc/notices/`: exact copies from the DXC repository at
the release tag (commit `b6a4228f970e6900a4caaf54e8ba95bf0d22f939`) and from its submodules
at the commits that the tag uses. They are embedded in `engine`. `SOURCE.txt` in the package
lists the address of each original, with the release, the archive address and its checksum.

| File in the package | Original | Covers |
| --- | --- | --- |
| `LICENSE-LLVM.txt` | release archive | `dxcompiler.dll` |
| `LICENCE-MIT.txt` (the archive's spelling) | release archive | `d3d12shader.h`, which is not packaged |
| `DirectXShaderCompiler-LICENSE.txt` | DXC `LICENSE.TXT` | DXC, LLVM and the third-party code in LLVM's support library; its last part is about build and test tools only |
| `DirectXShaderCompiler-ThirdPartyNotices.txt` | DXC `ThirdPartyNotices.txt` | LLVM, Clang, OpenBSD regular expressions |
| `miniz-LICENSE.txt` | DXC `lib/DxilCompression/LICENSE.TXT` | miniz |
| `miniz-zip-NOTICE.txt` | DXC `lib/DxilCompression/miniz.c`, lines 2952 to 2977 | the zip part of miniz, with an author that the file above does not name |
| `HLSL-headers-LICENSE.txt` | DXC `tools/clang/lib/Headers/hlsl/LICENSE.txt` | the HLSL headers embedded in the library |
| `SPIRV-Tools-LICENSE.txt` | SPIRV-Tools `LICENSE` at `340b4c41f92610d914abbf3754ba2354856a580f` | SPIRV-Tools |
| `SPIRV-Headers-LICENSE.txt` | SPIRV-Headers `LICENSE` at `fb1379425b16e58dcbdda7be0f8604a7f5cdce78` | SPIRV-Headers |
| `DirectX-Headers-LICENSE.txt` | DirectX-Headers `LICENSE` at `980971e835876dc0cde415e8f9bc646e64667bf7` | DirectX-Headers |

- **`LICENCE-MIT.txt`:** `docs/ReleaseNotes.md` at the tag assigns the MIT licence to
  `d3d12shader.h` and `LICENSE-LLVM.txt` to all other files. Apart from line endings, the
  text is the licence of DirectX-Headers.
- **`LICENSE-MS.txt` is left out:** the same release notes put `dxcompiler.dll` under
  `LICENSE-LLVM.txt` and do not list `LICENSE-MS.txt`. The text is titled "Microsoft DirectX
  Shader Compiler" and names no file, so beside `dxcompiler.dll` it would look like that
  library's licence. Our reading, which no DXC document confirms, is that these terms are for
  `dxil.dll` and the command-line tools. No package contains those files; one that adds any of
  them must add these terms too.
- **Incomplete notices stop packaging:** all texts are checked before anything is written,
  and the library is written after them. A missing embedded file stops the build of `engine`.

For a new DXC release, copy the texts again at its tag and submodule commits, update the
addresses and the checksums in `packaging/dxc/third_party.rs`, and look for third-party code
that was added.

## AppImage

`--format appimage` packs the same staged layout into one executable
`<destination>` file (name it `*.AppImage`; any new file name is accepted). The
staged package becomes an AppDir with these files added at its root:

```text
AppRun               POSIX sh, 0755: resolves its own directory with readlink -f on $0, then exec "$HERE/runtime" "$@"
<id>.desktop         Type=Application, Name=<project name>, Exec=runtime, Icon=<id>, Categories=Game;, Terminal=false
<id>.png, .DirIcon   the default engine icon (256x256 PNG; the manifest has no icon field yet)
```

`<id>` is the project name reduced to lowercase ASCII letters and digits, each other
run of characters (including non-ASCII ones) becoming one `-`, with leading and
trailing `-` dropped and at most 64 characters; a name with no ASCII letter or digit
gives `game` (`First Project` is `first-project`). The runtime finds `game/project.json`
beside itself (see the lookup rules above), so `AppRun` passes no project argument.
`AppRun` never reads an inherited `APPDIR` (a nested AppImage or stale variable could
point at another image); it always locates itself from `$0`.

Building needs a Linux host and
[`appimagetool`](https://github.com/AppImage/appimagetool/releases):

| Variable | Meaning |
| --- | --- |
| `ENGINE_APPIMAGETOOL` | Path of the `appimagetool` executable. When set and non-empty it is the only candidate. Otherwise `appimagetool` is searched on `PATH`. |
| `ENGINE_APPIMAGE_RUNTIME` | Optional path of a pinned [type2 runtime](https://github.com/AppImage/type2-runtime/releases), passed as `--runtime-file` so the tool never downloads a runtime while packaging. |

`scripts/package/fetch-appimagetool.sh <dest-dir>` downloads the pinned `appimagetool` 1.9.1 and type2
runtime 20251108 (x86_64), verifies their SHA-256 checksums and prints the two paths;
CI and the [release workflow](#release-workflow) both use it so the pins live in one place.

Packaging fails before anything is staged, and before the game is compiled, with
`tooling.appimage.unsupported_host` (not a Linux host, for example Windows or macOS),
`tooling.appimage.tool_missing` (no executable `appimagetool`) or
`tooling.appimage.runtime_missing` (`ENGINE_APPIMAGE_RUNTIME` is not a file).
`tooling.appimage.failed` reports a tool that could not start, exited non-zero or wrote
no file. The tool runs with `APPIMAGE_EXTRACT_AND_RUN=1` (it needs no FUSE) and
`--no-appstream`. `ARCH` is always set from the host architecture (an inherited
`ARCH` is ignored), and the CI variables `appimagetool` 1.9.1 reads to guess update
information (`GITHUB_REPOSITORY`, `GITHUB_REPOSITORY_OWNER`, `GITHUB_TOKEN`,
`TRAVIS_*`, `CI_PROJECT_URL`, `CI_COMMIT_REF_NAME`, `CI_JOB_NAME`) and `OWD` are
removed from its environment, so no update information or `.zsync` file is
produced. The tool is given a not-yet-existing output path in a staging directory
next to the destination, and the result is published with
no-clobber, so an existing destination is refused with `tooling.destination.exists`
and a failure publishes nothing. The result key is `appimage` (not `archive`).

Limits of an AppImage package:

- **Host libraries.** The AppImage bundles only the runtime and the game. Vulkan
  (`libvulkan`), ALSA, X11 and Wayland libraries come from the host; `libvulkan` is
  deliberately not bundled because it must match the host GPU driver.
- **glibc.** The runtime links the glibc of the machine that built it, so it runs on
  that glibc or newer. CI builds on `ubuntu-22.04`, the oldest supported baseline.
- **Read-only mount.** An AppImage is a read-only squashfs mounted at run time, so the
  game must not write beside the executable. Player saves and settings already go to
  the user-data root (see Player data), never into the package.
- **FUSE.** Running the file needs FUSE 2, or `--appimage-extract-and-run`
  (`APPIMAGE_EXTRACT_AND_RUN=1`) where it is missing, as on CI runners.
- **Not provided.** Signing, update information and bundled shared libraries.

## macOS app bundle

`--format app` arranges the same content as a macOS application bundle. The
destination is the new `<Name>.app` directory: it must end in `.app` (matched
case-insensitively, with a name before it) or it is refused with
`tooling.destination.invalid`, and an existing path is refused with
`tooling.destination.exists`, as for the other formats. The result key is `app`; the
result also reports `bundle_id`, `targets`, `signing` (`ad-hoc` or `identity`),
`generation`/`fingerprint` (the arm64 build, the one recorded in `generation.json`) and
`x86_64_generation`; `launchers` is empty.

```text
Name.app/
  Contents/
    Info.plist
    PkgInfo                 APPL????
    MacOS/runtime           universal (arm64 + x86_64) executable, 0755
    Resources/
      game/                 project content (project.json at top)
      licenses/             engine-LICENSE, runtime-Cargo.lock, notices, dependencies.json
      generation.json       the arm64 generation
      package-host.json     platform macos, architecture universal
      PACKAGE.txt
      <id>.icns             default engine icon
    Frameworks/             empty; nested code goes here (the Steam variant: libsteam_api.dylib)
```

There is no `run.cmd` or `run.sh`: the bundle starts from Finder or by running
`Contents/MacOS/runtime`, which resolves `../Resources/game/project.json` from its own
location (see the lookup rules above), so no project argument is needed. The staging
code is the same function as for the other formats with a different layout; nothing
is copied that the directory package would not contain.

`Info.plist` keys: `CFBundleExecutable` (`runtime`), `CFBundleIdentifier`,
`CFBundleName` (the project name cut to 15 characters, Apple's limit for the short
name), `CFBundleDisplayName` (the project name), `CFBundleShortVersionString` `0.1.0`
and `CFBundleVersion` `1` (the manifest has no version field yet), `CFBundlePackageType`
`APPL`, `CFBundleIconFile` (`<id>.icns`), `LSMinimumSystemVersion` `11.0`,
`NSHighResolutionCapable`, `LSApplicationCategoryType` `public.app-category.games`, and
`CFBundleDevelopmentRegion`, `CFBundleInfoDictionaryVersion` and `NSPrincipalClass`.
All values are XML-escaped. `<id>` is the project name reduced as for the AppImage
(`First Project` is `first-project`). `LSMinimumSystemVersion` is the higher of the
deployment targets of the pinned toolchain (`rustc --print deployment-target`, unstable,
reports 11.0 for `aarch64-apple-darwin` and 10.12 for `x86_64-apple-darwin` on Rust
1.99.1) so one value is true for both slices; setting `MACOSX_DEPLOYMENT_TARGET`
changes the binaries but not this key.

The default bundle identifier is `local.engine.<id>`, which claims no real domain.
Pass `--bundle-id <reverse.dns>` (for example `com.studio.game`) for anything shipped.
It must have at most 255 characters and two or more dot-separated components, each
made of ASCII letters, digits and `-` and neither starting nor ending in `-`;
anything else is refused with `tooling.app.bundle_id_invalid`, before the game is
compiled. `--bundle-id` with another format is a usage error.

The icon is the default engine icon (the manifest has no icon field) as an Apple Icon
Image file: the `icns` magic and total length, then one `ic08` entry (256x256 PNG; the
type table is on the "Apple Icon Image format" Wikipedia page) holding the PNG
unchanged, with big-endian lengths that include their 8-byte headers.

### Universal build

Packaging builds the generation twice, once per Rust target, and joins the two
executables with `lipo -create -output Contents/MacOS/runtime`. Both targets must be
installed before packaging:

```text
rustup target add aarch64-apple-darwin x86_64-apple-darwin
```

The build runs on a macOS host only. Before anything is compiled, packaging fails with
`tooling.app.unsupported_host` (not macOS, for example Windows or Linux),
`tooling.app.tool_missing` (`lipo`, `xattr` or `codesign` not on `PATH`),
`tooling.app.target_missing` (a Rust target is not installed; the message names the
`rustup target add` command) or `tooling.app.toolchain_failed` (`rustc` could not be
started to look for the targets). `tooling.app.lipo_failed` reports a `lipo` that could not
start, exited non-zero or wrote no file. The two builds go through the normal native
generation cache (a different fingerprint per target, sharing the usual native target
directory), so a second package run is fast. A failure at any step publishes nothing.

### Signing

The finished bundle is always signed. First every extended attribute is removed from
the staged bundle with `xattr -cr <bundle>` (Finder metadata or resource forks copied
from the project would make `codesign` fail with "detritus not allowed"; failure is
`tooling.app.xattr_failed`). Nested code under `Contents/Frameworks` is signed
first, one item at a time in name order, then the bundle; `--deep` is not used to sign.

| Variable | Meaning |
| --- | --- |
| `ENGINE_MACOS_SIGN_IDENTITY` | Optional signing identity (a `Developer ID Application: ...` certificate name or SHA-1 hash that is in the keychain). Unset or empty means an ad-hoc signature. The value is not stored in the bundle or written to the result. |

- Unset: `codesign --force --sign - --timestamp=none <path>` (ad-hoc, no certificate
  needed; this is what CI runs).
- Set: `codesign --force --sign <identity> --options runtime --timestamp <path>` (hardened
  runtime and a secure timestamp, as notarisation requires). No entitlements file is
  passed.
- `tooling.app.codesign_failed` reports a `codesign` that could not start or failed.

The bundle is staged in a `.engine-export-*` directory next to the destination under its
final `<Name>.app` name (`codesign` only treats a `*.app` directory as a bundle),
signed there, and then renamed into place. The destination is refused if it exists,
checked before the build starts and again just before the rename; the rename itself
is not atomic against another process creating an empty directory at the destination
in that instant (POSIX `rename` replaces an empty directory), so the export boundary
is for trusted directories, as for the other formats.

**Gatekeeper.** An ad-hoc signed bundle runs on the machine that built it and runs
anywhere it was not downloaded. A copy that arrives through a browser, chat or other
download carries the quarantine attribute and is blocked as from an unidentified
developer until the user approves it in System Settings, Privacy and Security (or
removes the attribute with `xattr -dr com.apple.quarantine <bundle>`). Distribution
without that prompt needs a Developer ID signature and notarisation.

**Notarisation (documented only, not run or verified).** After signing with a Developer
ID identity, a release job would run, with Apple credentials supplied from secrets:

```text
ditto -c -k --keepParent Name.app Name.zip
xcrun notarytool submit Name.zip --wait --keychain-profile <profile>
xcrun stapler staple Name.app
```

`engine` does not run these steps and no part of them has been executed: they stay
unverified until a signing identity and Apple credentials exist. Archiving a bundle also
needs `ditto` (not `zip`), which keeps the extended attributes and symbolic links a
signature depends on.

Notes for the Steam dylib: it belongs in `Contents/Frameworks/` and is never signed by
the packager. Valve's `libsteam_api.dylib` is already signed (a Developer ID class
signature with the hardened-runtime flag, identifier `com.valvesoftware.steam`) and its
redistribution terms forbid modifying the file, so `sign_bundle` skips it and signs the
bundle around it; the bundle seal covers the library file and `codesign --verify --deep
--strict` checks its own signature. The packager runs that verification itself for a
Steam bundle and stops with `tooling.app.steam_signature_invalid` instead of re-signing
Valve's file. With an ad-hoc bundle signature (the default) the executable has no
library validation, so the library loads. With `ENGINE_MACOS_SIGN_IDENTITY` the
hardened runtime is on and library validation would reject a library of another team:
that case needs the `com.apple.security.cs.disable-library-validation` entitlement on the
executable, which the packager does not add yet (Developer ID signing is unverified).

Limits of the bundle: it is verified only on macOS CI (job "App bundle (macOS)"); the
file generators, layout, identifier rules and tool error handling are unit tested on
every OS with fake tools.

## Release workflow

`.github/workflows/release.yml` packages one project for every desktop platform,
smoke-tests each artifact the way a user receives it and uploads it. It is the only
place where all four release artifacts are built; `ci.yml` keeps testing the same
formats with the dev profile and uploads nothing.

**Triggers.**

- `workflow_dispatch` (Actions, "Release", Run workflow) accepts `project`,
  the project's manifest directory relative to the repository root (it holds
  `project.json`; default `examples/first-project`), and `profile`, `release` (default)
  or `dev`, the two values `engine project package --profile` accepts. The optional
  `bundle_id` input sets `--bundle-id` for the macOS app and macOS Steam test depot.
  GitHub offers the
  button only once the file is on the default branch; after that,
  `gh workflow run release.yml --ref <branch> -f project=<dir> -f profile=<profile>`
  also runs it from another branch.
- A push of a tag matching `v*` packages `examples/first-project` with the release
  profile and then drafts a GitHub release (below).
- `pull_request`, only when `.github/workflows/release.yml`, `scripts/package/**`,
  the packaging code (`crates/engine-tooling/src/packaging.rs` and `packaging/**`) or a
  Steam packaging input (`crates/engine-steam/src/redistributable.rs`,
  `crates/engine-steam/build.rs`, `crates/engine-tooling/build.rs`) changes, so a
  change to the pipeline or the packaging code runs end to end before it merges (with
  the default project and profile). A pull request into `train/*` skips every job
  ([release trains](testing.md#release-trains)). It is not a required check.

**Inputs are validated** by `scripts/package/release-meta.sh` before any build: the
project must be a relative path of letters, digits, `.`, `_`, `-` and `/` with no
empty, `.` or `..` component and no component starting with `-`, an existing directory holding
`project.json`, and must resolve (symlinks included) inside the checkout. The profile
must be `release` or `dev`. The values reach the scripts and build steps only through
`env:`, never through `${{ }}` text inside a shell script.

**Jobs.** `prepare` validates and derives the names; four independent package jobs and
three Steam smoke jobs then run on the runners CI uses; `checksums` needs the four package
jobs; `publish` needs `checksums` and the three Steam jobs (a failing Steam smoke test
blocks the draft release, but no Steam file is part of it).

| Job | Runner | Format | Artifact (`<id>-<version>-` then) |
| --- | --- | --- | --- |
| Windows zip | `windows-2025-vs2026` | `zip` | `windows-x86_64.zip` |
| Linux tar.gz | `ubuntu-24.04` | `tar.gz` | `linux-x86_64.tar.gz` |
| Linux AppImage | `ubuntu-22.04` (oldest supported glibc) | `appimage` | `linux-x86_64.AppImage` |
| macOS app | `macos-26` | `app`, zipped | `macos-universal.app.zip` |
| Steam depot (Windows) | `windows-2025-vs2026` | `steam-depot`, zipped | none: smoke test only |
| Steam depot (Linux) | `ubuntu-22.04` | `steam-depot`, zipped | none: smoke test only |
| Steam depot (macOS) | `macos-26` | `steam-depot`, zipped with `ditto` | none: smoke test only |

The Steam rows build and smoke-test only. A Steam depot holds Valve's `steam_api` library,
which Valve allows to be distributed only as part of a game published through Steam under
your Steamworks agreement ([Steam](steam.md#redistribution-terms-for-the-bundled-steam-libraries)),
so those zips are neither uploaded as artifacts, nor checksummed, nor attached to a release;
they exist for the length of the job.

Each job uses the CI setup: pinned action SHAs, the toolchain from `rust-toolchain.toml`
(`scripts/ci/install-toolchain.sh`) and `Swatinem/rust-cache` with its own cache key
(saved only on `main`). Workflow permissions are `contents: read`; only `publish` has
`contents: write`. Dispatches with a custom bundle identifier run independently.
Only pull request runs are cancelled by a newer push. Every job has a timeout.

**Artifact names.** `<id>` is the manifest `name` reduced exactly like the AppImage id
(lowercase ASCII letters and digits, other runs one `-`, at most 64 characters, `game`
when nothing is left: `First Project` is `first-project`). The manifest has no version
field (an unknown key is rejected), so `<version>` is the tag without its leading `v` on
a tag run and `dev-<first 7 characters of the commit>` otherwise; a tag with characters
other than letters, digits, `.`, `_` and `-` is refused. An archive's top-level
folder is its file name without `.zip` or `.tar.gz`. The macOS bundle inside the zip is
`<id>.app`. Tags and dispatches with an empty identifier use `local.engine.<id>`.
For distribution, set `bundle_id` to a reverse-DNS identifier under a domain you own.
This leaves the ad-hoc signature and notarisation status unchanged. Packaging PRs
exercise a test identifier on the standalone app. Both macOS smoke tests compare
`CFBundleIdentifier` in the extracted `Info.plist` with the expected value.

**Smoke checks** run on the artifact itself, in `scripts/package/smoke-archive.sh`,
`smoke-appimage.sh` and `smoke-app.sh`, which `ci.yml` calls too. Each check group runs
even when an earlier one failed, and the script fails if any did.

- Archives (zip, tar.gz): extracted into a fresh directory (Windows zips use
  `Expand-Archive` with errors made fatal, Linux zips `unzip`, tar.gz `tar`); exactly one top-level folder; `runtime[.exe]`,
  `run.sh`/`run.cmd`, `game/project.json`, `generation.json`, `PACKAGE.txt` and
  `licenses/` present; on Windows, when `ENGINE_DXC_ARCHIVE` is set, `dxcompiler.dll` and
  its licence (the depot check does the same); on Linux `runtime` and `run.sh` are executable; the runtime, started
  with no project argument from an unrelated directory, and the launcher both exit 0 with
  `--headless --ticks 3`.
- AppImage: no `.zsync` file next to it; `--appimage-extract-and-run --headless --ticks 3`
  (the runners have no FUSE); `--appimage-extract` gives an AppDir with `AppRun`,
  `runtime`, `game/project.json`, `.DirIcon`, `<id>.png` and exactly one `.desktop` file, `<id>.desktop`, that passes
  `desktop-file-validate` (the id must equal the one in the artifact name); the extracted
  `AppRun` starts from a read-only tree with `APPDIR` unset.
- macOS app: the zip, made with `ditto -c -k --sequesterRsrc --keepParent`, is unpacked
  with `ditto -x -k` so the signature of what a user downloads is what is checked:
  `plutil -lint`, `Contents/Resources/<id>.icns` is the only icon, no launcher scripts, `lipo -archs` lists `x86_64` and `arm64`,
  `codesign --verify --deep --strict`, a resolve-only run that prints
  `.../Resources/game/project.json`, a headless run, and under `arch -x86_64` when Rosetta is installed
  the same two runs if the translated CPU meets the x86-64-v3 baseline, otherwise a
  check that the start-up check refuses cleanly (without Rosetta the slice is built
  but not run).
  `ditto` is used because `zip` drops the extended attributes and symbolic links a
  signature depends on.
- Steam depots (`scripts/package/smoke-steam-depot.sh`, after `zip-depot.sh` made the zip:
  Python's `zipfile` on Windows and Linux, `ditto` on macOS): the zip is extracted, one
  top-level folder, only the host's `content/<platform>/`, `README.txt`, the app build
  script for app 480 and exactly one depot build script that the app script names, the
  runtime and `game/project.json`, Valve's library where the runtime loads it, and no
  `steam_appid.txt` anywhere. Linux checks the runtime's `NEEDED` entry and `$ORIGIN`
  run path with `readelf` and that `ldd` (with `LD_LIBRARY_PATH` unset) resolves
  `libsteam_api.so` to the depot copy; macOS checks `otool -L`/`-l` for the `@rpath`
  reference and the Frameworks rpath, that the library is universal, `codesign --verify
  --deep --strict` on the bundle and on the library alone, and that the library still
  carries Valve's identifier. Last, the runtime runs `--headless --ticks 3` from an
  unrelated directory with no Steam client (the runners have none) and must exit 0 with
  the run report's `steam.state` either `not_running` or `init_failed`. The runners have
  no Steam client installed, which Steam reports as a failed initialisation ("could not
  determine Steam client install directory" on Windows, no `steamclient.so` on Linux)
  rather than as a client that is not running; both are soft states.

**Checksums and artifacts.** Every package job uploads its file with `actions/upload-artifact`
(artifacts `release-windows-zip`, `release-linux-tar-gz`, `release-linux-appimage`,
`release-macos-app-zip`; the files are already compressed, so they are stored as is).
`checksums` downloads them, fails unless exactly the four expected files exist, writes
`SHA256SUMS` (`sha256sum` format, verified with `sha256sum -c`) and uploads it as
`sha256sums` (a name the `release-*` download pattern cannot match, so a re-run of the job
never sees the file of an earlier attempt). Actions artifacts do not keep file modes, so a downloaded AppImage
needs `chmod +x`.

**Tag to draft release.** A pushed `v*` tag runs the whole workflow, and when every job
passes, `publish` runs `gh release create <tag> --draft --verify-tag` with the four
files and `SHA256SUMS`. The release stays a draft: someone reviews the files and
publishes it by hand. After a failed run the draft, if one was created, has to be deleted
before the run is repeated, because the release already exists. A dispatch or a pull
request never creates a release.

**What stays manual.**

- Developer ID signing and notarisation of the macOS app (see Signing above): the
  workflow ships the ad-hoc signed bundle, so a downloaded copy is quarantined by
  Gatekeeper until the user approves it.
- Steam depot upload (SteamCMD with partner credentials; see [Steam](steam.md)). The
  Steam rows only build and smoke-test the depot layout for Valve's test app 480 and keep
  nothing; a shipped game packages its own depot with its own app id.
- Publishing the draft release and writing its notes.
- Real-window, GPU and audio checks: the smoke runs are headless.

Static checks (`actionlint` for the workflow, `shellcheck` for the scripts) do not cover
the behaviour; the behaviour of the four jobs, the caches, the uploads and the draft
release is established only by a run on GitHub (the pull request run for changes to the
pipeline, a dispatch or a tag afterwards).

## Steam variant

A package built by a tooling binary with `--features steam` for a manifest with a `steam`
block links the real Steam backend, so every format also places Valve's unmodified
`steam_api` library where the runtime loads it, and never `steam_appid.txt`:

| Format | Library |
| --- | --- |
| `dir`, `zip`, `tar.gz`, `appimage` | next to `runtime[.exe]` (`steam_api64.dll`, `libsteam_api.so`) |
| `app` | `Contents/Frameworks/libsteam_api.dylib` |
| `steam-depot` | the same place as the host's package, below `content/<platform>/` |

The library is found through `ENGINE_STEAM_API_LIB`, then `STEAM_SDK_LOCATION`, then the
pinned `steamworks-sys` source; a missing one is `tooling.steam.library_missing` before
anything is compiled. `--format steam-depot` writes the SteamPipe layout (`content/`,
`scripts/app_build_<app id>.vdf`, `scripts/depot_build_<depot id>.vdf`, `README.txt`) for
the host platform. Details, the loading evidence, the macOS signing outcome and how to
combine the depots of three hosts are in
[Steam](steam.md#shipping-the-steam-variant). A default build (no `steam` feature, or a
manifest without the block) is packaged exactly as before.

## Verification status

Package tests build and run real external fixture crates, and launch the packaged
runtime and `run.cmd` headlessly from an unrelated working directory. Packaging
`examples/first-project` with the default release profile on Windows produced the
layout above, and `run.cmd --headless --ticks 3` run from another directory printed
an `ok` run result and returned the runtime's exit status (`2` for invalid
arguments). A packaged run with a real window, GPU playback and audio is a separate
check that headless launches do not establish. Windows is the validated packaging
platform; the Linux `tar.gz` round trip (package, extract with `tar`, run the runtime
with no arguments and `run.sh`, both `--headless --ticks 3`) is exercised in CI
(job "Workspace tests (Linux)"), while the macOS bundle is verified only by CI. The AppImage
layout, `AppRun`, `.desktop` and icon generation and the tool error codes are unit
tested on every OS; the Steam library staging and the depot layout and VDF text are unit
tested on every OS with a fake runtime and a fake library, the Windows depot was also built
and run locally with the real library, and the Linux and macOS depots (the `$ORIGIN`
and `@rpath` loading, Valve's dylib signature) are verified only by the release workflow's
Steam rows; the real AppImage (`appimagetool` run, then the file started with
`--appimage-extract-and-run --headless --ticks 3`, `--appimage-extract` and
`desktop-file-validate`) is built and checked only by the CI job "AppImage (Linux)". The
`.app` layout, `Info.plist`, `.icns`, bundle identifier rules and tool error codes are
unit tested on every OS (the `lipo`/`codesign` calls with fake tools on Unix); the real
universal build, `plutil -lint`, `lipo -archs`, the resolve-only and headless launches,
`codesign --verify` and the Rosetta run of the x86_64 slice happen only in the CI job
"App bundle (macOS)".
The release workflow runs the same smoke scripts on its release-profile
artifacts (see [Release workflow](#release-workflow)).
