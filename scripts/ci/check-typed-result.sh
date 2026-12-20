#!/usr/bin/env bash
# Type-check engine-core and every migrated crate under the typed engine_core::Result.
#
# The `engine_typed_result` rustc cfg switches `engine_core::Result` from
# `anyhow::Result` to `Result<T, engine_core::Error>` ahead of the v0.2.0 contract step
# (std-errors-core in docs/plans/engine-roadmap.md). It is a cfg passed through
# RUSTFLAGS, not a Cargo feature, so `--all-features` cannot flip the alias for
# unmigrated crates. `-D warnings` rides in the same RUSTFLAGS, because no other job
# compiles with the typed cfg, so a warning that appears only under it would otherwise
# pass (the lint job's clippy builds without the cfg). RUSTFLAGS comes from
# scripts/ci/rustflags.sh, which keeps any
# RUSTFLAGS already set and adds back the x86-64-v3 baseline that a RUSTFLAGS value
# otherwise drops (docs/platforms.md); the engine-cpu guard test at the end proves it.
# The script builds into `${CARGO_TARGET_DIR:-target}/typed-result`, because a
# RUSTFLAGS change would otherwise rebuild over the normal build's artifacts. A crate counts as migrated once
# its src/lib.rs carries the standards procedure's step 6 deny attributes (marker:
# `deny(` followed by `missing_docs`), so parallel migrations never edit a shared list.
#
# Migrated crates are checked `--lib` only: RUSTFLAGS applies to every crate in the
# build, so `--all-targets` would compile unmigrated dev-dependencies under the typed
# alias. Each run prints the marked crates and the
# number of unmarked workspace crates, so the log shows migration progress. Marked
# crates other than engine-core and engine (exempt until the contract step) must also
# pass scripts/ci/check-anyhow-reexport.sh.
set -euo pipefail

cd "$(dirname "$0")/../.."

RUSTFLAGS="$(bash scripts/ci/rustflags.sh -D warnings --cfg engine_typed_result)"
export RUSTFLAGS
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}/typed-result"

# One "name<TAB>crate directory" line per workspace package, directories relative to
# the workspace root with forward slashes.
packages=$(cargo metadata --no-deps --format-version 1 --locked | python -c '
import json, os, sys
meta = json.load(sys.stdin)
root = meta["workspace_root"]
for package in meta["packages"]:
    directory = os.path.relpath(os.path.dirname(package["manifest_path"]), root)
    print(package["name"] + "\t" + directory.replace(os.sep, "/"))
' | tr -d '\r')

marked=()
marked_dirs=()
unmarked=0
while IFS=$'\t' read -r name directory; do
    [ -n "$name" ] || continue
    if [ -f "$directory/src/lib.rs" ] && rg -U -q 'deny\(\s*missing_docs' "$directory/src/lib.rs"; then
        marked+=("$name")
        marked_dirs+=("$name:$directory")
    else
        unmarked=$((unmarked + 1))
    fi
done <<<"$packages"

echo "Marked (migrated) crates: ${marked[*]:-none}"
echo "Unmarked workspace crates: $unmarked"

echo "RUSTFLAGS=$RUSTFLAGS CARGO_TARGET_DIR=$CARGO_TARGET_DIR"
echo "== cargo check -p engine-core --all-targets (cfg engine_typed_result)"
cargo check -p engine-core --all-targets --locked

status=0
reexport_dirs=()
for entry in "${marked_dirs[@]}"; do
    name="${entry%%:*}"
    directory="${entry#*:}"
    case "$name" in
        engine-core) continue ;;
        engine) ;;
        *) reexport_dirs+=("$directory") ;;
    esac
    echo "== cargo check -p $name --lib (cfg engine_typed_result)"
    cargo check -p "$name" --lib --locked || status=1
done

if [ "${#reexport_dirs[@]}" -gt 0 ]; then
    echo "== check-anyhow-reexport.sh ${reexport_dirs[*]}"
    bash scripts/ci/check-anyhow-reexport.sh "${reexport_dirs[@]}" || status=1
else
    echo "== check-anyhow-reexport.sh: no marked crates outside engine-core and engine"
fi
# engine-cpu builds without engine crates, so its library tests compile under the
# typed cfg; the guard fails if this script's RUSTFLAGS lost the x86-64-v3 baseline.
echo "== cargo test -p engine-cpu --lib baseline_is_x86_64_v3 (x86-64-v3 guard)"
cargo test -p engine-cpu --lib --locked baseline_is_x86_64_v3 || status=1
exit "$status"
