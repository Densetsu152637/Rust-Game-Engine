#!/usr/bin/env bash
# Fail when any given path still uses the `engine_core::anyhow` re-export.
#
# Usage: check-anyhow-reexport.sh [rg arguments and paths...]
#        check-anyhow-reexport.sh --self-test
#
# This is the single source of truth for finding users of the re-export (see the
# std-errors-core node of docs/plans/engine-roadmap.md). Multiline mode catches
# rustfmt-split groups such as `use engine_core::{\n    anyhow,` and `engine::core::{..}`
# imports. Extra arguments pass through to rg, for example `--glob '!**/plans/**'`.
# Exit status: 0 when nothing matches, 1 on a match, 2 on an rg error.
set -euo pipefail

pattern='engine_core::(\{[^}]*)?anyhow|engine(::core)?::(\{[^}]*)?anyhow'

check() {
    local status=0
    rg -U -n "$pattern" "$@" || status=$?
    case "$status" in
        0)
            echo "error: the engine_core::anyhow re-export is still used (matches above)" >&2
            return 1
            ;;
        1) return 0 ;;
        *)
            echo "error: rg failed with exit status $status" >&2
            return 2
            ;;
    esac
}

self_test() {
    work="$(mktemp -d)"
    trap 'rm -rf "$work"' EXIT
    mkdir -p "$work/fail" "$work/pass"
    printf 'use engine_core::anyhow::bail;\n' >"$work/fail/plain.rs"
    printf 'use engine_core::{\n    anyhow,\n    EngineApp,\n};\n' >"$work/fail/split.rs"
    printf 'use engine::core::{EngineApp, anyhow::Context};\n' >"$work/fail/facade_core.rs"
    printf 'use engine::{\n    anyhow::Result,\n    core::EngineApp,\n};\n' >"$work/fail/facade.rs"
    printf '# Ok::<(), engine_core::anyhow::Error>(())\n' >"$work/fail/readme.md"
    printf 'use anyhow::Context;\nuse engine_core::{EngineApp, Error};\n' >"$work/pass/own_anyhow.rs"
    printf 'use engine::core::EngineApp;\nfn f() -> engine_core::Result<()> { Ok(()) }\n' \
        >"$work/pass/facade.rs"
    local file failed=0
    for file in "$work"/fail/*; do
        if check "$file" >/dev/null 2>&1; then
            echo "self-test: expected a match in $(basename "$file")" >&2
            failed=1
        fi
    done
    if ! check "$work/pass" >/dev/null 2>&1; then
        echo "self-test: unexpected match in the passing fixtures" >&2
        check "$work/pass" || true
        failed=1
    fi
    if [ "$failed" -eq 0 ]; then
        echo "self-test: ok"
    fi
    return "$failed"
}

if [ "${1:-}" = "--self-test" ]; then
    self_test
else
    check "$@"
fi
