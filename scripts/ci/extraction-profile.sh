#!/usr/bin/env bash
# Measure one release profile on Linux. Keep the next build cold and reclaim disk.
set -euo pipefail

cd "$(dirname "$0")/../.."
target=$(mktemp -d)
trap 'rm -rf -- "$target"' EXIT
export CARGO_TARGET_DIR="$target"

TIMEFORMAT='Cold engine-tooling build (seconds) %3R'
time cargo build --release -p engine-tooling --locked
stat --format='engine binary (bytes) %s' "$target/release/engine"

# Divan measures 200 frames per case. Repeat to expose run-to-run variability.
for run in {1..5}; do
    printf '\nExtraction run %d\n' "$run"
    cargo bench -p engine-project --bench extraction --locked
done
