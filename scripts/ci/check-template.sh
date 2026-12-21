#!/usr/bin/env bash
# Compile the whole game template (templates/game, including src/main.rs) against
# this checkout. The template pins `engine` by a release tag that may not exist yet,
# and Cargo fetches a [patch]ed git source anyway, so a temporary copy depends on the
# checkout by path instead. Nothing in templates/game is modified.
set -euo pipefail

cd "$(dirname "$0")/../.."
root="$(pwd)"
if command -v cygpath >/dev/null 2>&1; then
    root="$(cygpath -m "$root")"
fi
work="$(mktemp -d)"
# Leave the copy before removing it: Windows cannot delete the working directory.
trap 'cd "$root"; rm -rf "$work"' EXIT
cp -R templates/game/. "$work/"
# Seed dependency versions from the workspace lockfile.
cp Cargo.lock "$work/Cargo.lock"
sed -i -E "s|^engine = \{ git = .*\$|engine = { path = \"$root/crates/engine\" }|" "$work/Cargo.toml"
if ! grep -q "^engine = { path = " "$work/Cargo.toml"; then
    echo "templates/game/Cargo.toml: engine dependency line not found" >&2
    exit 1
fi
# Build into the checkout's own target directory (or the caller's CARGO_TARGET_DIR) so
# the dependency artifacts of the workspace job are reused rather than rebuilt. Cargo
# runs from the copy, so the template's own .cargo/config.toml applies (as it does in
# a game created from it) and the checkout's does not.
target_dir="${CARGO_TARGET_DIR:-$root/target}"
cd "$work"
cargo clippy --all-targets --target-dir "$target_dir" -- -D warnings

# On x86_64 the template's config must compile the game for the x86-64-v3 baseline
# (docs/platforms.md), with the same flags as the engine so its artifacts are reused.
# Touching src/main.rs makes the verbose check rebuild only the game crate, whose
# rustc command line must carry the flag.
host="$(rustc -vV | sed -n 's/^host: //p' | tr -d '\r')"
case "$host" in
    x86_64-*)
        package="$(sed -n 's/^name = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"
        crate="${package//-/_}"
        touch src/main.rs
        log="$(cargo check --bins -v --target-dir "$target_dir" 2>&1)" || {
            printf '%s\n' "$log" >&2
            exit 1
        }
        if ! printf '%s\n' "$log" | grep -E -- "--crate-name $crate[ ].*--crate-type bin" \
            | grep -q -- "target-cpu=x86-64-v3"; then
            printf '%s\n' "$log" >&2
            echo "templates/game/.cargo/config.toml: $package is not built with -C target-cpu=x86-64-v3 on $host" >&2
            exit 1
        fi
        echo "templates/game builds $package with -C target-cpu=x86-64-v3 on $host"
        ;;
esac
