# Coding standards

The rules every change to this workspace follows. They apply the Imperium Doctrine
coding standards (Rust language defaults, maintainability limits) to this repository.
Where existing code does not meet a rule yet, the rule still applies to new code and to
every file or function a change touches. Existing crates are brought into line in
batches, crate by crate.

## Formatting and lints

- Format with rustfmt. On Windows run `bash scripts/ci/fmt-check.sh`, because
  `cargo fmt --all` can exceed the command-line length limit (`os error 206`).
- Crates inherit the workspace lints with `[lints] workspace = true`, which sets
  `unsafe_code = "forbid"` and `clippy::all = "warn"`. The six crates that need
  `unsafe` (listed under [Unsafe code](#unsafe-code)) declare their own `[lints]` table
  instead: it keeps `clippy::all = "warn"`, relaxes `unsafe_code` to `deny` (or leaves
  it allowed for FFI crates) and adds `unsafe_op_in_unsafe_fn = "deny"`. Any other crate
  uses the workspace table.
- CI denies warnings: `cargo clippy --workspace --all-targets --locked -- -D warnings`
  on Windows, and the same with `--all-features` on Linux.
- Stricter lints (`missing_docs`, `clippy::missing_errors_doc`,
  `clippy::missing_panics_doc`, `clippy::unwrap_used`, `clippy::expect_used`,
  `clippy::must_use_candidate`, `clippy::too_many_lines`,
  `clippy::undocumented_unsafe_blocks`) are switched on crate by crate as each crate
  is brought up to them. They are not set workspace-wide yet, because `-D warnings`
  would fail CI on the existing backlog.

## Size and shape

Counts are physical lines of non-test source, checkable with `wc -l`.

| Measure | Soft limit | Review trigger |
| --- | --- | --- |
| File or module | 400 lines | 800 lines |
| Function or method body | 50 lines | 100 lines |
| Nesting depth inside a function | 3 levels | 4 levels |
| Parameters of a function | 4 | 6 |

A change that creates a file over 800 lines, pushes one past it, or touches one already
over it splits that file in the same change. The same holds for functions over 100
lines. A large `match` dispatch is a review trigger even under these limits.

## Modules

- New modules use the `foo.rs` plus `foo/` layout, not `foo/mod.rs`. Existing
  `mod.rs` files move to the new layout when a change touches them.
- Items are `pub(crate)` unless another crate needs them.

## Errors and panics

- Libraries return `Result<T, E>` with a typed error enum (`thiserror`). Binaries
  (`engine-tooling`, examples) may use `anyhow` for context. Which error type each crate
  layer exposes is decided crate by crate, starting with `engine-core`; until a crate
  migrates, do not add new `anyhow` types to its public API.
- No `unwrap` or `expect` outside tests, except for an invariant documented on the same
  line. Expected failures never panic.

## Public API

- Every public item has a `///` doc comment; fallible functions document `# Errors`,
  and functions that can panic document `# Panics`.
- Add `#[must_use]` to results and builders that callers must not drop, and
  `#[non_exhaustive]` to public enums that may grow.
- Wrap domain values in newtypes instead of passing bare primitives.

## Unsafe code

- Only crates that cannot avoid it use `unsafe`: today `engine-acoustics-gpu`,
  `engine-render-rt`, `engine-dlss`, `engine-editor`, `engine-xr` and `engine-cpu`.
  `engine-dlss`, `engine-editor` and `engine-xr` call native libraries through FFI.
  `engine-cpu` denies `unsafe_code` crate-wide and allows it only in
  `src/windows_ffi.rs`: the Windows process affinity mask and the calling thread's
  group affinity and selected CPU Sets, which its topology and pinning dependency
  (`gdt-cpus`) does not expose reliably; see [Threading](threading.md).
  `engine-acoustics-gpu` and `engine-render-rt` each have one audited `unsafe` call,
  `wgpu::ExperimentalFeatures::enabled()`, which opts the device into experimental
  ray-tracing features.
- Every `unsafe` block carries a `// SAFETY:` comment that states the invariant it
  relies on, and sits behind a safe API.
- Miri is not run in CI. The FFI blocks call native libraries, and the wgpu opt-in
  only matters on a real GPU device; Miri can execute neither. A change that adds `unsafe` to pure Rust code adds
  a Miri job for that crate (`cargo +nightly miri test -p <crate>`).

## Dependencies

- Workspace crates are not published (`publish = false`) and are MIT licensed. Both
  values come from `[workspace.package]`.
- `deny.toml` configures `cargo deny check`: RustSec advisories, allowed licences, and
  crates.io as the only source. CI runs it in the supply-chain job. A new advisory is
  fixed by updating the dependency. An advisory with no fixed release gets an
  `ignore` entry that gives the reason and the path the crate arrives by.
- Exact pins (`=x.y.z`) are bumped together across the crates that share them.
