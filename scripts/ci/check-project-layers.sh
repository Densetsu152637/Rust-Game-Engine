#!/usr/bin/env bash
# Checks the module layering inside crates/engine-project that the crate split needs
# (docs/decisions/engine-project-split.md, Decision phase 1). No cargo.
#
# usage: check-project-layers.sh
#
# Fails when a core or area file names a module above its layer:
#   - every `crate::`, `super::` and `self::` path, in `use` trees of any shape and in
#     code, is resolved to a crate-root module; root re-exports are followed through lib.rs;
#   - `runtime` counts as core only for the items of the kernel files. Anything else, and
#     a glob or alias of the whole module, belongs to the top crate. This also rejects
#     `use super::*` in the kernel files;
#   - the document files listed below (authored components, descriptors, validators, asset
#     loaders) are core, wherever their directory is: they may import only the core and each
#     other, and a core file reaches them by the file's own path
#     (`crate::world::terrain::component::validate_scene`), not by an area's re-export;
#   - `Runtime` in a type or path position is a use of the top crate, however it was
#     imported. Strings, comments and the PcgMode::Runtime variant do not count.
# Also fails on a glob re-export from another project crate, on a module of lib.rs that no
# layer lists, on a listed document file that does not exist, and on a known violation that
# no longer occurs.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")/../../crates"

# Layers, as `crate: modules`. The top crate may import everything and is not scanned.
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
# Layers each area may import besides itself.
allowed='
core:
ui: core
net: core
sim: core net
world: core net sim
logic: core sim
'
# Files of runtime/ that belong to the core.
kernel='resources spawn frame script_registry'

# Document files that belong to the core, as `directory: files`.
documents='
acoustics: audio_components components descriptors document
networking: components errors replica settings
simulation: clip descriptors errors imported navmesh types
simulation/physics: descriptors settings types
simulation/physics: character/component destruction/component joints/component
simulation/physics: ragdoll/component vehicles/component
simulation/physics/deformables: cloth coupling fluid softbody
world: descriptors coordinates/component pcg/component streaming/component
world: water/component
world/foliage: assets component
world/terrain: assets component
world/tilemap: assets component validate
ui_tree: animation markup root schema selector state style style_schema stylesheet tree
ui_tree: widget accessibility/component binding/component world_panel/component
accessibility: component
captions: component track
localization: document
world_text: component
sequencer: component
video: component
xr: component
ai: component document env_query/component perception/component smart_object/component
ai: state_tree/component
gameplay: component progression/component
scripting: check component functions
'

# Known violations, as `importing file: targets`. The node that removes an edge deletes
# its entry; a stale entry fails the check.
known='
simulation/physics/request.rs: runtime::Runtime
world/water/request.rs: runtime::Runtime
'

kernel_files=()
for name in $kernel; do kernel_files+=("engine-project/src/runtime/$name.rs"); done
kernel_items=$(sed -nE \
    's/^pub(\([^)]*\))? (struct|enum|fn|trait|type|const) ([A-Za-z0-9_]+).*/\3/p' \
    "${kernel_files[@]}" | tr '\n' ' ')

# lib.rs comes first: the other files resolve root re-exports through it.
mapfile -t files < <(find engine-project*/src -name '*.rs' ! -path engine-project/src/lib.rs | sort)

awk -v layers="$layers" -v allowed="$allowed" -v known="$known" -v documents="$documents" \
    -v kernel="$kernel" -v kernel_items="$kernel_items" -f /dev/stdin \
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
    read_table(documents, document_entry, 0)
    for (entry in document_entry) {
        path = entry
        sub(SUBSEP, "/", path)
        is_document[path] = 1
    }
    read_set(kernel, kernel_file)
    read_set(kernel_items, kernel_item)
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
        if (second in kernel_item || second in kernel_file) return
        key = "runtime::" second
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
            i = (seg[1] == "crate" || seg[1] == "self") ? 2 : 1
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
        if (name in is_document) {
            layer = "core"
            document_found[name] = 1
        }
        if (parts[1] == "runtime" && n == 2 && (parts[2] in kernel_file)) layer = "core"
        if (layer == "") fail(source ": module " parts[1] " is in no layer")
    }
}

FNR == 1 { if (NR > 1) scan(); begin_file() }
{ tokenize($0) }
END {
    scan()
    for (path in is_document)
        if (!(path in document_found)) fail("listed document file does not exist: " path ".rs")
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
