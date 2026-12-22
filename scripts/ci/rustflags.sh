#!/usr/bin/env bash
# Print the RUSTFLAGS value a CI script must use instead of writing its own.
#
# Cargo takes rustflags from exactly one source, and a RUSTFLAGS environment variable
# beats the `[target.<triple>] rustflags` of .cargo/config.toml. A script that sets
# RUSTFLAGS therefore drops the x86-64-v3 baseline (docs/platforms.md) unless it adds
# the flag back, which this helper does:
#
#   export RUSTFLAGS="$(bash scripts/ci/rustflags.sh --cfg engine_typed_result)"
#
# Output: any RUSTFLAGS already set, then the arguments, then
# `-C target-cpu=x86-64-v3` when rustc's host is x86_64 (the baseline is for x86_64
# only; aarch64 and wasm32 builds are unaffected). The engine-cpu guard test
# `baseline_is_x86_64_v3` fails a build whose RUSTFLAGS lost the flag.
set -euo pipefail

flags=("$@")
host="$(rustc -vV | sed -n 's/^host: //p' | tr -d '\r')"
if [ -z "$host" ]; then
    echo "rustflags.sh: rustc -vV reported no host" >&2
    exit 1
fi
case "$host" in
    x86_64-*) flags+=(-C target-cpu=x86-64-v3) ;;
esac
# `${flags[*]+...}` keeps an empty array legal under `set -u` in bash 3.2 (macOS).
joined="${flags[*]+${flags[*]}}"
if [ -n "${RUSTFLAGS:-}" ] && [ -n "$joined" ]; then
    printf '%s %s\n' "$RUSTFLAGS" "$joined"
else
    printf '%s\n' "${RUSTFLAGS:-}$joined"
fi
