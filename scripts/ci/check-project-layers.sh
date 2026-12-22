#!/usr/bin/env bash
# Checks the module layering of the engine-project crates that the crate split needs
# (docs/decisions/engine-project-split.md). No cargo.
#
# usage: check-project-layers.sh
#
# The extracted layers are crates of their own, so the compiler rejects an upward import
# there. The other areas are still modules of engine-project; this script fails when one of
# their files names a module above its layer:
#   - every `crate::`, `super::` and `self::` path, in `use` trees of any shape and in
#     code, is resolved to a crate-root module; root re-exports are followed through lib.rs;
#   - `runtime` counts as core only for the items of the kernel files (the files of
#     engine-project-core/src/runtime). Anything else, and a glob or alias of the whole
#     module, belongs to the top crate;
#   - the document files of engine-project-core (authored components, descriptors,
#     validators, asset loaders) are core, wherever their directory is, when they are named by
#     the file's own path (`crate::world::terrain::component`), not by an area's re-export;
#   - `Runtime` in a type or path position is a use of the top crate, however it was
#     imported. Strings, comments and the PcgMode::Runtime variant do not count.
# Also fails on a glob re-export from another project crate, on a module of an extracted layer
# that is a file of engine-project (unless it is a local module, below), on a module of lib.rs
# that no layer lists, and on a known violation that no longer occurs.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")/../../crates"

# Layers, as `crate: modules`. The modules of an extracted layer are re-exports of its crate,
# engine-project-<layer>. The top crate may import everything and is not scanned.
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
extracted='core ui net sim'
# Modules of an extracted layer that engine-project keeps as a local module: it re-exports the
# layer's items by name and adds functions that build a `Runtime`. Its files, and the public
# items they define, belong to the top crate. Only a `crate::` or `super::` path that ends in such
# an item is rejected. A use through an imported module name (`physics::query_scene` after
# `use crate::simulation::physics`) is not seen; the compiler rejects it once the area is a crate.
local_modules='simulation'
# Layers each area still in engine-project may import besides itself.
allowed='
world: core net sim
logic: core sim
'
# Known violations, as `importing file: targets`. The node that removes an edge deletes
# its entry; a stale entry fails the check.
known='
world/water/request.rs: runtime::Runtime
'

# Module paths of the core crate's files. A module with submodules is not listed: an area may
# keep its runtime half at the same path.
core_files=()
kernel_files=()
while IFS= read -r file; do
    [[ $file == */mod.rs || -d engine-project-core/src/${file%.rs} ]] && continue
    core_files+=("$file")
    [[ $file == runtime/* ]] && kernel_files+=("engine-project-core/src/$file")
done < <(cd engine-project-core/src && find . -name '*.rs' ! -path ./lib.rs | sed 's|^\./||' | sort)
# Prints the name of each public item defined at the top level of a file; not its re-exports.
public_item='s/^pub(\([^)]*\))? (struct|enum|fn|trait|type|const) ([A-Za-z0-9_]+).*/\3/p'
kernel_items=$(sed -nE "$public_item" "${kernel_files[@]}" | tr '\n' ' ')
local_items=$(for module in $local_modules; do
    find "engine-project/src/$module" -name '*.rs' -exec sed -nE "$public_item" {} +
done | tr '\n' ' ')

# lib.rs comes first: the other files resolve root re-exports through it.
mapfile -t files < <(find engine-project*/src -name '*.rs' ! -path engine-project/src/lib.rs | sort)

awk -v layers="$layers" -v extracted="$extracted" -v allowed="$allowed" -v known="$known" \
    -v core_files="${core_files[*]}" -v kernel_items="$kernel_items" \
    -v local_modules="$local_modules" -v local_items="$local_items" -f /dev/stdin \
    engine-project/src/lib.rs "${files[@]}" <<'AWK'
function fail(message) { print message; failed = 1 }

# Reads `key: name name ...` lines into out[name] = key (by_name) or out[key, name] = 1.
function read_table(text, out, by_name,    rows, words, count, n, r, w, key) {
    count = split(text, rows, "\n")
    for (r = 1; r <= count; r++) {
        n = split(rows[r], words, " ")
        key = words[1]
        sub(/:$/, "", key)
        for (w = 2; w <= n; w++) {
            if (by_name) out[words[w]] = key
            else out[key, words[w]] = 1
        }
    }
}
function read_set(text, out,    words, n, w) {
    n = split(text, words, " ")
    for (w = 1; w <= n; w++) out[words[w]] = 1
}

BEGIN {
    read_table(layers, layer_of, 1)
    read_table(allowed, may_import, 0)
    read_table(known, is_known, 0)
    count = split(core_files, words, " ")
    for (w = 1; w <= count; w++) {
        path = words[w]
        sub(/\.rs$/, "", path)
        is_document[path] = 1
    }
    read_set(kernel_items, kernel_item)
    read_set(extracted, is_extracted)
    read_set(local_modules, is_local)
    read_set(local_items, local_item)
    split("runtime Runtime", runtime_path, " ")
}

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

# Whether the `/`-separated module path is a document file or an item in one.
function in_document(path) {
    while (path != "") {
        if (path in is_document) return 1
        if (!sub(/\/[^\/]*$/, "", path)) return 0
    }
    return 0
}

# Reports the path seg[from..n], seen on `line`, when this file's layer may not import it.
function check_path(seg, from, n, line,    first, second, path, i, key, to) {
    first = from <= n ? seg[from] : "self"
    second = from < n ? seg[from + 1] : "self"
    for (i = from; i <= n; i++) path = (path == "" ? "" : path "/") seg[i]
    if (in_document(path)) return
    if (first in root_module && !(first in layer_of)) {
        second = root_item[first]
        first = root_module[first]
    }
    if (first == "*" || first == "self") {
        key = "crate::" first
        to = "top"
    } else if (first == "runtime") {
        if (second in kernel_item) return
        key = "runtime::" second
        to = "top"
    } else if (first in is_local && seg[n] in local_item) {
        key = first "::" seg[n]
        to = "top"
    } else if (first in layer_of) {
        key = first
        to = layer_of[first]
    } else {
        return   # an item of lib.rs or schema
    }
    if (to == layer || (layer, to) in may_import) return
    if ((rel, key) in is_known) {
        seen[rel, key] = 1
        return
    }
    if (!((rel, key, line) in reported)) {
        reported[rel, key, line] = 1
        fail(source ":" line ": layer " layer " must not import " key " (layer " to ")")
    }
}

# One resolved path or `use` leaf: `path` is `::`-separated as written.
function leaf(path, alias, in_use, is_pub, line,    seg, n, i, here, n_here, depth) {
    n = split(path, seg, "::")
    if (in_use && is_pub && seg[1] ~ /^engine_project_[a-z0-9_]+$/ && seg[n] == "*")
        fail(source ":" line ": glob re-export from " seg[1] "; re-export items by name")
    if (is_root) {
        # Root re-exports: `pub use module::{Item as Name}`.
        if (in_use && n > 1 && seg[n] != "*") {
            i = seg[1] ~ /^(crate|self|engine_project_core)$/ ? 2 : 1
            root_module[alias] = seg[i]
            root_item[alias] = seg[i + 1]
        }
        return
    }
    if (layer == "" || layer == "top") return
    if (seg[1] == "crate") {
        check_path(seg, 2, n, line)
        return
    }
    if (seg[1] != "super" && seg[1] != "self") return
    # Resolve against the module path, which includes inline modules.
    depth = module_depth
    for (i = 1; i <= n && (seg[i] == "super" || seg[i] == "self"); i++)
        if (seg[i] == "super") depth--
    for (n_here = 0; n_here < depth; n_here++) here[n_here + 1] = module_path[n_here + 1]
    for (; i <= n; i++) here[++n_here] = seg[i]
    check_path(here, 1, n_here, line)
}

# Parses the `use` tree or path at token `i`, calls leaf() for each path, returns the
# index after it.
function tree(i, prefix, in_use, is_pub,    path, line, alias) {
    path = prefix
    line = token_line[i]
    if (token[i] == "::") i++
    while (1) {
        if (token[i] == "{") {
            i++
            while (i <= tokens && token[i] != "}") {
                i = tree(i, path, in_use, is_pub)
                if (token[i] == ",") i++
                else if (token[i] != "}") return i
            }
            return i + 1
        }
        if (token[i] !~ /^([A-Za-z_]|\*)/) {
            if (path != prefix) leaf(path, "", in_use, is_pub, line)
            return path == prefix ? i + 1 : i
        }
        path = (path == "" ? "" : path "::") token[i]
        alias = token[i]
        i++
        if (token[i] != "::") break
        # A turbofish or a macro fragment ends the path.
        if (token[i + 1] !~ /^([A-Za-z_*{])/) break
        i++
    }
    if (in_use && token[i] == "as") {
        alias = token[i + 1]
        i += 2
    }
    leaf(path, alias, in_use, is_pub, line)
    return i
}

# Whether token `i`, `Runtime`, is in a type or path position. A bare `Runtime` that starts
# a line inside braces can be an enum variant; in a `use` tree the path check covers it.
function names_runtime(i,    before, same_line) {
    if (token[i + 1] == "::") return 1
    before = token[i - 1]
    same_line = token_line[i - 1] == token_line[i]
    if (before == "::") return token[i - 2] ~ /^(crate|super|runtime)$/
    if (before ~ /^(mut|impl|dyn|for)$/) return 1
    if (before ~ /^[&(<:]$/) return 1
    if (before ~ /^[{,]$/) return same_line
    return before == ">" && token[i - 2] == "-"
}

function scan(    i, braces, file_depth, opened, before) {
    if (quote != "" || comment > 0) fail(source ": unterminated string or comment; fix the tokenizer")
    file_depth = module_depth
    for (i = 1; i <= tokens; ) {
        if (token[i] == "{") {
            braces++
        } else if (token[i] == "}") {
            if (module_depth > file_depth && opened[module_depth] == braces) module_depth--
            braces--
        } else if (token[i] == "mod" && token[i + 2] == "{") {
            braces++
            module_path[++module_depth] = token[i + 1]
            opened[module_depth] = braces
            i += 3
            continue
        } else if (token[i] == "use" && token[i + 1] ~ /^([A-Za-z_{]|::)/) {
            before = token[i - 1]
            i = tree(i + 1, "", 1, before == "pub" || before == ")")
            continue
        } else if (token[i] ~ /^(crate|super|self)$/ && token[i + 1] == "::" && token[i - 1] != "::") {
            i = tree(i, "", 0, 0)
            continue
        }
        i++
    }
    if (layer == "" || layer == "top") return
    for (i = 1; i <= tokens; i++)
        if (token[i] == "Runtime" && names_runtime(i)) check_path(runtime_path, 1, 2, token_line[i])
}

function begin_file(    n, parts, i, name) {
    source = FILENAME
    rel = FILENAME
    is_root = (FILENAME == "engine-project/src/lib.rs")
    tokens = comment = module_depth = 0
    quote = layer = ""
    split("", token)
    split("", token_line)
    if (sub(/^engine-project\/src\//, "", rel) && !is_root) {
        name = rel
        sub(/\.rs$/, "", name)
        n = split(name, parts, "/")
        if (parts[n] == "mod") n--
        for (i = 1; i <= n; i++) module_path[i] = parts[i]
        module_depth = n
        layer = layer_of[parts[1]]
        if (layer == "") fail(source ": module " parts[1] " is in no layer")
        if (parts[1] in is_local) layer = "top"
        if (layer in is_extracted) fail(source ": module " parts[1] " belongs in engine-project-" layer)
    }
}

FNR == 1 { if (NR > 1) scan(); begin_file() }
{ tokenize($0) }
END {
    scan()
    for (entry in is_known) {
        if (entry in seen) continue
        split(entry, pair, SUBSEP)
        fail("stale known violation, delete its entry: " pair[1] ": " pair[2])
    }
    if (failed) exit 1
    count = 0
    for (entry in seen) count++
    print "project layers ok (" count " known violations left)"
}
AWK
