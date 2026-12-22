#!/usr/bin/env bash
# Checks the layering of the engine-project crates (docs/decisions/engine-project-split.md).
# No cargo.
#
# usage: check-project-layers.sh
#
# Every layer is a crate of its own, engine-project-<layer>, so the compiler rejects an import
# from a crate that is not a dependency, and a use of `Runtime` below engine-project. This script
# covers what the compiler accepts. It fails on:
#   - a dependency of a layer crate on another project crate that its layer may not import;
#   - a glob re-export from another project crate, in `use` trees of any shape: a local item of
#     the same name would silently shadow the glob's item;
#   - a module in the sources of engine-project that belongs in a layer crate (unless it is a
#     local module, below), or that no list names.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")/../../crates"

# Modules, as `layer: modules`. engine-project re-exports those of the layer crates.
layers='
core: schema catalog content content_roots persistence threading input events
core: scheduled_events transforms walk services ui gameplay2d graphs model_import
core: rendering3d lights post raytracing indirect particles lighting2d
ui: ui_tree accessibility captions remap_ui localization world_text
net: networking
sim: simulation
world: world sequencer
logic: ai gameplay scripting
top: runtime document acoustics audio video xr ml host_service
'
# Modules of a layer crate that engine-project keeps as a local module: it re-exports the
# crate's items by name and adds functions that build a `Runtime`.
local_modules='simulation world'
# The project crates each layer crate may depend on.
allowed='
core:
ui: core
net: core
sim: core net
world: core net sim
logic: core sim
'

failed=0
fail() {
    echo "$1"
    failed=1
}

while IFS=: read -r layer may_import; do
    [[ -n $layer ]] || continue
    manifest=engine-project-$layer/Cargo.toml
    for dependency in $(sed -nE 's/^engine-project(-[a-z]+)?[ .=].*/engine-project\1/p' "$manifest"); do
        [[ " $may_import " == *" ${dependency#engine-project-} "* ]] ||
            fail "$manifest: layer $layer must not depend on $dependency"
    done
done <<<"$allowed"
for manifest in engine-project-*/Cargo.toml; do
    layer=${manifest#engine-project-}
    [[ $allowed == *$'\n'"${layer%/Cargo.toml}:"* ]] || fail "$manifest: the crate is in no layer"
done

for path in engine-project/src/*; do
    module=$(basename "$path" .rs)
    [[ $module == lib || " $local_modules " == *" $module "* ]] && continue
    layer=$(awk -v module="$module" \
        '{ for (i = 2; i <= NF; i++) if ($i == module) { sub(/:$/, "", $1); print $1 } }' <<<"$layers")
    case $layer in
        top) ;;
        '') fail "$path: module $module is in no layer" ;;
        *) fail "$path: module $module belongs in engine-project-$layer" ;;
    esac
done

mapfile -t files < <(find engine-project*/src -name '*.rs' | sort)
awk -f /dev/stdin "${files[@]}" <<'AWK' || failed=1
function fail(message) { print message; failed = 1 }

function push(text) { token[++tokens] = text; token_line[tokens] = FNR }

# Tokenizes one line, dropping comments, strings, character literals and lifetimes.
function tokenize(s,    c, end) {
    while (s != "") {
        if (comment > 0) {
            if (!match(s, /\*\/|\/\*/)) return
            comment += (substr(s, RSTART, 2) == "/*") ? 1 : -1
            s = substr(s, RSTART + 2)
        } else if (quote != "") {
            if (!raw) {
                if (!match(s, /^([^"\\]|\\.)*"/)) return
                s = substr(s, RLENGTH + 1)
            } else {
                end = index(s, quote)
                if (!end) return
                s = substr(s, end + length(quote))
            }
            quote = ""
        } else if (match(s, /^[ \t\r]+/)) {
            s = substr(s, RLENGTH + 1)
        } else if (substr(s, 1, 2) == "//") {
            return
        } else if (substr(s, 1, 2) == "/*") {
            comment = 1
            s = substr(s, 3)
        } else if (match(s, /^b?r#*"/)) {
            quote = substr(s, 1, RLENGTH - 1)
            s = substr(s, RLENGTH + 1)
            sub(/^b?r/, "", quote)
            quote = "\"" quote
            raw = 1
        } else if (match(s, /^[A-Za-z_][A-Za-z0-9_]*/)) {
            push(substr(s, 1, RLENGTH))
            s = substr(s, RLENGTH + 1)
        } else if (match(s, /^[0-9][A-Za-z0-9_]*/)) {
            push("0")
            s = substr(s, RLENGTH + 1)
        } else {
            c = substr(s, 1, 1)
            if (c == "\"") {
                quote = c
                raw = 0
                s = substr(s, 2)
            } else if (match(s, /^'\\.[^']*'/)) {
                s = substr(s, RLENGTH + 1)
            } else if (match(s, /^'[A-Za-z_][A-Za-z0-9_]*/) && substr(s, RLENGTH + 1, 1) != "'") {
                s = substr(s, RLENGTH + 1)
            } else if (match(s, /^'[^']+'/)) {
                s = substr(s, RLENGTH + 1)
            } else if (substr(s, 1, 2) == "::") {
                push("::")
                s = substr(s, 3)
            } else {
                push(c)
                s = substr(s, 2)
            }
        }
    }
}

# One leaf of a `use` tree: `path` is `::`-separated as written.
function leaf(path, is_pub, line,    seg, n) {
    n = split(path, seg, "::")
    if (is_pub && seg[1] ~ /^engine_project_[a-z0-9_]+$/ && seg[n] == "*")
        fail(source ":" line ": glob re-export from " seg[1] "; re-export items by name")
}

# Parses the `use` tree at token `i`, calls leaf() for each path, returns the index after it.
function tree(i, prefix, is_pub,    path, line) {
    path = prefix
    line = token_line[i]
    if (token[i] == "::") i++
    while (1) {
        if (token[i] == "{") {
            i++
            while (i <= tokens && token[i] != "}") {
                i = tree(i, path, is_pub)
                if (token[i] == ",") i++
                else if (token[i] != "}") return i
            }
            return i + 1
        }
        # A macro fragment ends the path.
        if (token[i] !~ /^([A-Za-z_]|\*)/) return path == prefix ? i + 1 : i
        path = (path == "" ? "" : path "::") token[i]
        i++
        if (token[i] != "::") break
        i++
    }
    if (token[i] == "as") i += 2
    leaf(path, is_pub, line)
    return i
}

function scan(    i, before) {
    if (quote != "" || comment > 0) fail(source ": unterminated string or comment; fix the tokenizer")
    for (i = 1; i <= tokens; ) {
        if (token[i] == "use" && token[i + 1] ~ /^([A-Za-z_{]|::)/) {
            before = token[i - 1]
            i = tree(i + 1, "", before == "pub" || before == ")")
        } else {
            i++
        }
    }
}

function begin_file() {
    source = FILENAME
    tokens = comment = 0
    quote = ""
    split("", token)
    split("", token_line)
}

FNR == 1 { if (NR > 1) scan(); begin_file() }
{ tokenize($0) }
END {
    scan()
    exit failed
}
AWK
((failed == 0)) || exit 1
echo "project layers ok"
