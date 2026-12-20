"""Check docs/plans/engine-roadmap.md against the node-per-PR plan format.

Usage:
    python check_roadmap.py <plan.md>              check the plan, print ready set and critical path
    python check_roadmap.py --self-test <plan.md>  inject defects into the plan and assert each is reported
    python check_roadmap.py --mermaid <plan.md>    print the Mermaid block derived from the node table

Checks:
- the node table header is exactly | ID | Status | Depends on | Owner | Paths | PR |;
- statuses are pending, in progress, in review, done, blocked (with a reason) or owner-deferred;
- the PR cell is filled for in progress, in review and done nodes; a done node names a PR
  (#N), a merge SHA or "pre-rule"; in review needs #N; in progress needs #N, or prints a
  warning while it still says "draft to open"; a pending node has an empty PR cell;
- a done PR cell's SHA is backticked or follows "merged" (a bare hex-like word is rejected);
- every Depends-on ID is a node (not a group, not itself) and the graph is acyclic;
- every dependency of an in progress, in review or done node is done (dependents start
  only after the upstream PR merged);
- only an owner-deferred node may depend on an owner-deferred node (a deferred node never
  blocks the rest of the roadmap: drop the edge with an edge note or defer the dependent);
- the Mermaid block holds only plain "a --> b" edges, "graph <direction>", classDef,
  class and %% lines, one statement per line (-.->, ==>, other arrows and ';'-chained
  statements are reported);
- open node acceptance checks name at least one backticked command: a span starting with
  a command word (cargo, bash, python, rg, grep, find, ls, git, gh, for, sh) or scripts/,
  so a backticked path alone is not a check;
- the Mermaid edges equal the table edges and the Mermaid classes match the statuses
  (done -> done, in progress -> active, in review -> review, blocked -> blocked,
  owner-deferred -> deferred, pending -> no class);
- every node has exactly one "## Node <ID>:" body and every body has a row; open node
  bodies carry all seven fields and no body repeats status or edges;
- groups (| Group | Status | Nodes | Note |) list existing nodes, are not node IDs, and
  are done exactly when all their nodes are done;
- group Nodes cells and body Aliases lines are comma lists of backticked IDs (or "none"
  for aliases); any other token is reported, never silently dropped;
- aliases never equal a node ID, and an alias carried by several nodes is a group name.
"""

import re
import sys

COLUMNS = ["ID", "Status", "Depends on", "Owner", "Paths", "PR"]
GROUP_COLUMNS = ["Group", "Status", "Nodes", "Note"]
STATUSES = ("pending", "in progress", "in review", "done", "blocked", "owner-deferred")
CLASS_OF_STATUS = {"done": "done", "in progress": "active", "in review": "review",
                   "blocked": "blocked", "owner-deferred": "deferred", "pending": None}
BODY_FIELDS = ("Objective", "Checklist", "Aliases", "Edge notes", "Acceptance checks",
               "Outcome", "Handoff notes")
DONE_FIELDS = ("Objective", "Outcome")
NO_DEPS = ("", "-", "—", "none")
ID_RE = r"[a-z0-9][a-z0-9-]*"
# A done PR cell names #N, "pre-rule", a backticked SHA or "merged <sha>"; a bare hex-like
# word such as "defaced" is not a SHA.
DONE_PR_RE = re.compile(r"#\d+|pre-rule|`[0-9a-f]{7,40}`|\bmerged\s+[0-9a-f]{7,40}\b")
# Acceptance checks of an open node must name at least one backticked command: a span that
# starts with a command word or a scripts/ path (a backticked file path alone is no check).
COMMAND_WORDS = ("cargo", "bash", "python", "rg", "grep", "find", "ls", "git", "gh", "for", "sh")
COMMAND_RE = re.compile(r"`\s*(?:(?:" + "|".join(COMMAND_WORDS) + r")\s|scripts/)[^`]*`")  # may wrap
MERMAID_EDGE_RE = r"^\s*" + ID_RE + r"\s*-->\s*" + ID_RE + r"\s*$"
# Lines a Mermaid block may hold besides plain edges: one statement per line, no ';'
# (which would chain a second statement, such as an unsupported arrow, onto a valid one).
MERMAID_OTHER_RE = re.compile(r"^\s*($|graph\s+(TD|TB|BT|LR|RL)\s*$|classDef\s[^;]*$|"
                              r"class\s+[a-z0-9,-]+\s+[a-z]+\s*$|%%)")
PR_NUMBER_RE = re.compile(r"#\d+")
# Placeholder an in progress node may carry until root opens its draft PR (warning only).
DRAFT_TO_OPEN = "draft to open"


def cells_of(line):
    return [c.strip() for c in line.strip().strip("|").split("|")]


def table_after(lines, header_prefix):
    """Return (header cells, data rows) of the first table whose header starts with the prefix."""
    start = next((i for i, l in enumerate(lines) if l.startswith(header_prefix)), None)
    if start is None:
        return None, []
    rows = []
    for line in lines[start + 2:]:
        if not line.startswith("|"):
            break
        rows.append(cells_of(line))
    return cells_of(lines[start]), rows


def backticked_ids(cell):
    """Split a comma-separated cell into (IDs, rejected tokens); each entry must be `ID`."""
    ids, bad = [], []
    for tok in (t.strip() for t in cell.split(",")):
        m = re.fullmatch(r"`(" + ID_RE + r")`", tok)
        if m:
            ids.append(m.group(1))
        else:
            bad.append(tok)
    return ids, bad


def base_status(status):
    return status.split(" (")[0].strip()


def parse(text):
    """Parse the plan into a dict; structural problems go into plan['errors']."""
    errors = []
    lines = text.splitlines()
    header, raw_rows = table_after(lines, "| ID |")
    rows = {}
    if header is None:
        errors.append("node table header '| ID | ...' not found")
    elif header != COLUMNS:
        errors.append(f"node table columns {header} != {COLUMNS}")
    for cells in raw_rows:
        if len(cells) != len(COLUMNS):
            errors.append(f"node row has {len(cells)} cells, expected {len(COLUMNS)}: {cells[0]}")
            continue
        node_id = cells[0].strip("`")
        deps = [] if cells[2] in NO_DEPS else [d.strip().strip("`") for d in cells[2].split(",")]
        if node_id in rows:
            errors.append(f"duplicate table ID {node_id}")
        rows[node_id] = {"status": cells[1], "deps": deps, "owner": cells[3],
                         "paths": cells[4], "pr": cells[5]}

    gheader, graw = table_after(lines, "| Group |")
    groups = {}
    if gheader is not None and gheader != GROUP_COLUMNS:
        errors.append(f"group table columns {gheader} != {GROUP_COLUMNS}")
    for cells in graw:
        if len(cells) != len(GROUP_COLUMNS):
            errors.append(f"group row has {len(cells)} cells: {cells[0]}")
            continue
        name = cells[0].strip("`")
        if name in groups:
            errors.append(f"duplicate group {name}")
        members, bad = backticked_ids(cells[2])
        for tok in bad:
            errors.append(f"group {name}: member token {tok!r} is not a backticked ID")
        groups[name] = {"status": cells[1], "members": members}

    bodies, body_order = {}, []
    parts = re.split(r"^(?=## )", text, flags=re.M)
    for part in parts:
        m = re.match(r"## Node (" + ID_RE + r"):", part)
        if m:
            body_order.append(m.group(1))
            bodies.setdefault(m.group(1), part)

    aliases = {}
    for node_id, body in bodies.items():
        m = re.search(r"^- Aliases:(.*)$", body, re.M)
        if not m or m.group(1).strip().lower().startswith("none"):
            aliases[node_id] = []
            continue
        names, bad = backticked_ids(m.group(1))
        for tok in bad:
            errors.append(f"{node_id}: alias token {tok!r} is not a backticked ID")
        aliases[node_id] = names

    block = re.search(r"```mermaid\n(.*?)```", text, re.S)
    edges, classes, duplicates = set(), {}, []
    if block is None:
        errors.append("no mermaid block found")
    else:
        mermaid = block.group(1)
        for line in mermaid.splitlines():
            # Any other arrow (-.->, ==>, ---, chained or labelled) would render an edge the
            # table does not have, so every line is a plain edge or a known statement.
            if not re.match(MERMAID_EDGE_RE, line) and not MERMAID_OTHER_RE.match(line):
                errors.append(f"unsupported Mermaid line (only plain 'a --> b' edges): {line.strip()}")
        edges = set(re.findall(r"^\s*(" + ID_RE + r")\s*-->\s*(" + ID_RE + r")\s*$", mermaid, re.M))
        for ids, name in re.findall(r"^\s*class\s+([a-z0-9,-]+)\s+([a-z]+)\s*$", mermaid, re.M):
            for node_id in ids.split(","):
                if node_id in classes:
                    duplicates.append(node_id)
                classes[node_id] = name
    return {"errors": errors, "warnings": [], "rows": rows, "groups": groups, "bodies": bodies,
            "body_order": body_order, "aliases": aliases, "edges": edges,
            "classes": classes, "duplicates": duplicates}


def class_errors(rows, classes, duplicates):
    """Compare Mermaid class assignments with the table statuses."""
    errors = [f"{n}: assigned more than one Mermaid class" for n in sorted(set(duplicates))]
    for n in sorted(set(classes) - set(rows)):
        errors.append(f"{n}: Mermaid class {classes[n]!r} for a node not in the table")
    for n, row in sorted(rows.items()):
        status = base_status(row["status"])
        expected = CLASS_OF_STATUS.get(status)
        actual = classes.get(n)
        if actual != expected:
            errors.append(f"{n}: table status {status!r} needs Mermaid class "
                          f"{expected or 'none'}, found {actual or 'none'}")
    return errors


def topo_order(rows):
    indeg = {n: len([d for d in r["deps"] if d in rows]) for n, r in rows.items()}
    dependents = {n: [] for n in rows}
    for n, r in rows.items():
        for d in r["deps"]:
            if d in rows:
                dependents[d].append(n)
    order, queue = [], sorted(n for n, d in indeg.items() if d == 0)
    while queue:
        n = queue.pop(0)
        order.append(n)
        for m in sorted(dependents[n]):
            indeg[m] -= 1
            if indeg[m] == 0:
                queue.append(m)
    return order


def check(text):
    """Return (errors, plan) for the plan text."""
    plan = parse(text)
    rows, groups, bodies = plan["rows"], plan["groups"], plan["bodies"]
    errors = list(plan["errors"])
    errors += class_errors(rows, plan["classes"], plan["duplicates"])
    warnings = plan["warnings"]

    for node_id, row in rows.items():
        status, pr = base_status(row["status"]), row["pr"]
        if status not in STATUSES:
            errors.append(f"{node_id}: bad status {row['status']!r}")
        if status == "blocked" and "(" not in row["status"]:
            errors.append(f"{node_id}: blocked without a reason")
        if status in ("in progress", "in review", "done") and not pr:
            errors.append(f"{node_id}: status {status!r} needs the PR column filled")
        if status == "done" and pr and not DONE_PR_RE.search(pr):
            errors.append(f"{node_id}: done node PR {pr!r} names no PR, merge SHA or pre-rule")
        if status == "pending" and pr:
            errors.append(f"{node_id}: status 'pending' must have an empty PR cell, found {pr!r}")
        if status in ("in progress", "in review") and pr and not PR_NUMBER_RE.search(pr):
            if status == "in progress" and DRAFT_TO_OPEN in pr:
                warnings.append(f"{node_id}: in progress without a PR number ({pr!r}); "
                                "fill #N when its draft PR opens")
            else:
                errors.append(f"{node_id}: status {status!r} needs a PR number (#N), found {pr!r}")
        for dep in row["deps"]:
            if dep == node_id:
                errors.append(f"{node_id}: depends on itself")
            elif dep in groups and dep not in rows:
                errors.append(f"{node_id}: depends on group {dep} (edges go between nodes)")
            elif dep not in rows:
                errors.append(f"{node_id}: unknown dependency {dep}")
            elif status != "owner-deferred" and base_status(rows[dep]["status"]) == "owner-deferred":
                errors.append(f"{node_id}: depends on owner-deferred {dep}; drop the edge with an "
                              "edge note or mark the dependent owner-deferred too")
            elif status in ("in progress", "in review", "done") and \
                    base_status(rows[dep]["status"]) != "done":
                # A dependent starts only after its upstream PR merged into the base.
                errors.append(f"{node_id}: status {status!r} but dependency {dep} is "
                              f"{base_status(rows[dep]['status'])!r}, not done")

    order = topo_order(rows)
    if len(order) != len(rows):
        errors.append("cycle among: " + ", ".join(sorted(set(rows) - set(order))))

    table_edges = {(d, n) for n, r in rows.items() for d in r["deps"]}
    for e in sorted(table_edges - plan["edges"]):
        errors.append(f"edge in table, missing in Mermaid: {e[0]} --> {e[1]}")
    for e in sorted(plan["edges"] - table_edges):
        errors.append(f"edge in Mermaid, missing in table: {e[0]} --> {e[1]}")

    seen = set()
    for n in plan["body_order"]:
        if n in seen:
            errors.append(f"{n}: more than one node body")
        seen.add(n)
    for n in sorted(set(rows) - set(bodies)):
        errors.append(f"{n}: no node body")
    for n in sorted(set(bodies) - set(rows)):
        errors.append(f"{n}: body without table row")
    for n, body in bodies.items():
        if n not in rows:
            continue
        needed = DONE_FIELDS if base_status(rows[n]["status"]) == "done" else BODY_FIELDS
        for field in needed:
            if not re.search(r"^- " + re.escape(field) + r"( \([^)]*\))?:", body, re.M):
                errors.append(f"{n}: body lacks field '{field}'")
        if needed is BODY_FIELDS:
            m = re.search(r"^- Acceptance checks:(.*?)(?=^- |\Z)", body, re.M | re.S)
            if m and not COMMAND_RE.search(m.group(1)):
                errors.append(f"{n}: acceptance checks name no backticked command")
        if re.search(r"^- (Status|Depends on):", body, re.M):
            errors.append(f"{n}: body repeats status or edges (the table owns them)")

    for name, g in groups.items():
        if name in rows:
            errors.append(f"group {name}: name collides with a node ID")
        if not g["members"]:
            errors.append(f"group {name}: lists no nodes")
        for m in g["members"]:
            if m not in rows:
                errors.append(f"group {name}: unknown node {m}")
        all_done = all(base_status(rows[m]["status"]) == "done" for m in g["members"] if m in rows)
        if g["status"] not in ("done", "open"):
            errors.append(f"group {name}: status {g['status']!r} is not done or open")
        elif (g["status"] == "done") != all_done:
            errors.append(f"group {name}: status {g['status']!r} but all nodes done is {all_done}")

    carriers = {}
    for n, names in plan["aliases"].items():
        if len(names) != len(set(names)):
            errors.append(f"{n}: repeats an alias")
        for a in names:
            carriers.setdefault(a, []).append(n)
            if a in rows:
                errors.append(f"{n}: alias {a} collides with a node ID")
    for a, nodes in sorted(carriers.items()):
        if len(nodes) > 1 and a not in groups:
            errors.append(f"alias {a} is carried by {', '.join(sorted(nodes))} but is not a group name")
    return errors, plan


def ready_and_critical(rows):
    status = {n: base_status(r["status"]) for n, r in rows.items()}
    ready = sorted(n for n, r in rows.items()
                   if status[n] == "pending" and all(status.get(d) == "done" for d in r["deps"]))
    best, prev = {}, {}
    for n in topo_order(rows):
        # Done and owner-deferred nodes add nothing to the remaining work.
        w = 0 if status[n] in ("done", "owner-deferred") else 1
        cand = [(best[d], d) for d in rows[n]["deps"] if d in best]
        b, p = max(cand) if cand else (0, None)
        best[n], prev[n] = b + w, p
    path = []
    end = max(best, key=lambda n: (best[n], n)) if best else None
    while end is not None:
        if status[end] not in ("done", "owner-deferred"):
            path.append(end)
        end = prev[end]
    return ready, list(reversed(path))


def mermaid_of(rows):
    out = ["graph TD"]
    for n in topo_order(rows):
        for d in rows[n]["deps"]:
            out.append(f"  {d} --> {n}")
    out += ["  classDef done fill:#d4edda,stroke:#2e7d32",
            "  classDef active fill:#fff3cd,stroke:#b8860b",
            "  classDef review fill:#d1ecf1,stroke:#0c5460",
            "  classDef blocked fill:#f8d7da,stroke:#b71c1c",
            "  classDef deferred fill:#e2e3e5,stroke:#6c757d"]
    for status, cls in CLASS_OF_STATUS.items():
        if cls is None:
            continue
        ids = [n for n in topo_order(rows) if base_status(rows[n]["status"]) == status]
        if ids:
            out.append(f"  class {','.join(ids)} {cls}")
    return "\n".join(out)


def main(path):
    text = open(path, encoding="utf-8").read()
    errors, plan = check(text)
    rows = plan["rows"]
    counts = {}
    for r in rows.values():
        counts[base_status(r["status"])] = counts.get(base_status(r["status"]), 0) + 1
    print("nodes:", len(rows), counts, "groups:", len(plan["groups"]))
    for w in plan["warnings"]:
        print("WARNING: " + w)
    if errors:
        print("ERRORS:")
        for e in errors:
            print("  " + e)
        return 1
    ready, path_nodes = ready_and_critical(rows)
    print("ready:", ", ".join(ready) or "(none)")
    deferred = sorted(n for n, r in rows.items() if base_status(r["status"]) == "owner-deferred")
    print("owner-deferred (not required for completion):", ", ".join(deferred) or "(none)")
    print("critical path (%d open nodes): %s" % (len(path_nodes), " -> ".join(path_nodes)))
    print("OK: columns, statuses, PR cells, dependencies, acyclic, Mermaid edges and classes, "
          "bodies, groups and aliases all valid")
    return 0


def set_cell(text, node_id, col, value):
    """Return text with one cell of a node row replaced."""
    out = []
    for line in text.splitlines(keepends=True):
        if line.startswith("|") and cells_of(line)[0].strip("`") == node_id and len(cells_of(line)) == len(COLUMNS):
            cells = cells_of(line)
            cells[COLUMNS.index(col)] = value
            line = "| " + " | ".join(cells) + " |\n"
        out.append(line)
    return "".join(out)


def drop_class(text, node_id):
    """Return text with node_id removed from its Mermaid class line."""
    def strip(m):
        ids = [i for i in m.group(2).split(",") if i != node_id]
        return m.group(1) + ",".join(ids) + m.group(3)
    return re.sub(r"^(\s*class\s+)([a-z0-9,-]+)(\s+[a-z]+\s*)$", strip, text, flags=re.M)


def self_test(path):
    """Inject one defect at a time into the plan and assert each is reported."""
    text = open(path, encoding="utf-8").read()
    errors, plan = check(text)
    if errors:
        print("SELF-TEST FAILED: the unmodified plan already has errors:", errors[:5])
        return 1
    rows, groups = plan["rows"], plan["groups"]
    by_status = lambda s: next(n for n, r in rows.items() if base_status(r["status"]) == s)
    pending, done = by_status("pending"), by_status("done")
    # The owner-deferred case needs one owner-deferred node in the plan.
    deferred = next((n for n, r in rows.items() if base_status(r["status"]) == "owner-deferred"), None)
    with_dep = next(n for n, r in rows.items() if r["deps"])
    dep = rows[with_dep]["deps"][0]
    open_group = next(g for g, v in groups.items() if v["status"] == "open")
    done_group = next(g for g, v in groups.items() if v["status"] == "done")
    no_edge = next((a, b) for a in rows for b in rows
                   if a != b and (a, b) not in plan["edges"] and (b, a) not in plan["edges"])
    other_id = next(n for n in rows if n != pending)
    # A pending node with a dependency that is not done (for the dependency-status cases).
    blocked_by, open_dep = next((n, d) for n, r in rows.items() if base_status(r["status"]) == "pending"
                                for d in r["deps"] if base_status(rows[d]["status"]) != "done")

    cases = [
        ("status/class mismatch", drop_class(text, done),
         f"{done}: table status 'done' needs Mermaid class done, found none"),
        ("bad status", set_cell(text, pending, "Status", "started"), f"{pending}: bad status 'started'"),
        ("blocked without reason", set_cell(text, pending, "Status", "blocked"), f"{pending}: blocked without a reason"),
        ("done without PR", set_cell(text, done, "PR", ""), f"{done}: status 'done' needs the PR column filled"),
        ("done PR without reference", set_cell(text, done, "PR", "merged"), f"{done}: done node PR 'merged'"),
        ("dependency on a group",
         set_cell(text, pending, "Depends on", ", ".join(rows[pending]["deps"] + [open_group])),
         f"{pending}: depends on group {open_group}"),
        ("unknown dependency",
         set_cell(text, pending, "Depends on", ", ".join(rows[pending]["deps"] + ["no-such-node"])),
         f"{pending}: unknown dependency no-such-node"),
        ("cycle", set_cell(text, dep, "Depends on", ", ".join(rows[dep]["deps"] + [with_dep])), "cycle among:"),
        ("extra Mermaid edge", text.replace("graph TD\n", f"graph TD\n  {no_edge[0]} --> {no_edge[1]}\n", 1),
         f"edge in Mermaid, missing in table: {no_edge[0]} --> {no_edge[1]}"),
        ("missing body", text.replace(f"## Node {pending}:", f"## Removed {pending}:", 1), f"{pending}: no node body"),
        ("duplicate body", text + f"\n## Node {pending}: duplicate\n\n- Objective: x\n", f"{pending}: more than one node body"),
        ("orphan body", text + "\n## Node orphan-node: stray\n\n- Objective: x\n", "orphan-node: body without table row"),
        ("missing body field",
         re.sub(r"(## Node " + re.escape(pending) + r":.*?)^- Handoff notes:", r"\1- Handoff:", text, count=1, flags=re.M | re.S),
         f"{pending}: body lacks field 'Handoff notes'"),
        ("status in body",
         re.sub(r"^(## Node " + re.escape(pending) + r":.*)$", r"\1" + "\n\n- Status: pending", text,
                count=1, flags=re.M),
         f"{pending}: body repeats status or edges"),
        ("group done too early", text.replace(f"| `{open_group}` | open |", f"| `{open_group}` | done |", 1),
         f"group {open_group}: status 'done' but all nodes done is False"),
        ("alias collides with ID",
         re.sub(r"(## Node " + re.escape(pending) + r":.*?)^- Aliases:.*$", r"\1- Aliases: `" + other_id + "`",
                text, count=1, flags=re.M | re.S),
         f"{pending}: alias {other_id} collides with a node ID"),
        ("bad header", text.replace("| Owner | Paths | PR |", "| Owner | Paths | Link |", 1), "node table columns"),
        ("unbackticked open member in a done group",
         re.sub(r"^(\| `" + re.escape(done_group) + r"` \| done \| [^|]*?)( \|)", r"\1, " + pending + r"\2",
                text, count=1, flags=re.M),
         f"group {done_group}: member token {pending!r} is not a backticked ID"),
        ("unbackticked alias",
         re.sub(r"(## Node " + re.escape(pending) + r":.*?)^- Aliases:.*$", r"\1- Aliases: `x-alias`, bare-alias",
                text, count=1, flags=re.M | re.S),
         f"{pending}: alias token 'bare-alias' is not a backticked ID"),
        ("pending with a PR", set_cell(text, pending, "PR", "#99 (merged)"),
         f"{pending}: status 'pending' must have an empty PR cell"),
        ("in review without a PR number",
         set_cell(set_cell(text, pending, "Status", "in review"), pending, "PR", "soon"),
         f"{pending}: status 'in review' needs a PR number"),
        ("in progress without a PR number",
         set_cell(set_cell(text, pending, "Status", "in progress"), pending, "PR", "branch only"),
         f"{pending}: status 'in progress' needs a PR number"),
        ("done node over an open dependency",
         set_cell(set_cell(text, blocked_by, "Status", "done"), blocked_by, "PR", "#99 (merged `abcdef1`)"),
         f"{blocked_by}: status 'done' but dependency {open_dep} is"),
        ("in review node over an open dependency",
         set_cell(set_cell(text, blocked_by, "Status", "in review"), blocked_by, "PR", "#98"),
         f"{blocked_by}: status 'in review' but dependency {open_dep} is"),
        ("done PR with a hex-like word", set_cell(text, done, "PR", "defaced"),
         f"{done}: done node PR 'defaced'"),
        ("dotted Mermaid arrow", text.replace("graph TD\n", f"graph TD\n  {no_edge[0]} -.-> {no_edge[1]}\n", 1),
         "unsupported Mermaid line"),
        ("thick Mermaid arrow", text.replace("graph TD\n", f"graph TD\n  {no_edge[0]} ==> {no_edge[1]}\n", 1),
         "unsupported Mermaid line"),
        ("Mermaid statement chained with ';'",
         text.replace("graph TD\n", f"graph TD; {no_edge[0]} -.-> {no_edge[1]}\n", 1),
         "unsupported Mermaid line"),
        ("acceptance checks with only a backticked path",
         re.sub(r"(## Node " + re.escape(pending) + r":.*?)^- Acceptance checks:.*?(?=^- )",
                r"\1- Acceptance checks: `docs/hardware-verification.md` exists.\n", text,
                count=1, flags=re.M | re.S),
         f"{pending}: acceptance checks name no backticked command"),
        ("acceptance checks without a command",
         re.sub(r"(## Node " + re.escape(pending) + r":.*?)^- Acceptance checks:.*?(?=^- )",
                r"\1- Acceptance checks: it works.\n", text, count=1, flags=re.M | re.S),
         f"{pending}: acceptance checks name no backticked command"),
    ]
    if deferred is not None:
        cases.append(("dependency on an owner-deferred node",
                      set_cell(text, pending, "Depends on", ", ".join(rows[pending]["deps"] + [deferred])),
                      f"{pending}: depends on owner-deferred {deferred}"))
    else:
        print("note: no owner-deferred node in the plan; that case is skipped")
    failed = []
    placeholder = set_cell(set_cell(text, pending, "Status", "in progress"), pending, "PR",
                           DRAFT_TO_OPEN + " (branch `x`)")
    errs, mplan = check(placeholder)
    if any("needs a PR number" in e for e in errs) or not any(pending in w for w in mplan["warnings"]):
        failed.append("in progress placeholder: expected a warning and no PR-number error")
    for name, mutated, wanted in cases:
        if mutated == text:
            failed.append(f"{name}: mutation did not apply")
            continue
        errs, _ = check(mutated)
        if not any(wanted in e for e in errs):
            failed.append(f"{name}: expected an error containing {wanted!r}, got {errs[:4]}")
    if failed:
        print("SELF-TEST FAILED:")
        for f in failed:
            print("  " + f)
        return 1
    print(f"SELF-TEST OK: {len(cases)} injected defects are each reported; "
          "the in progress placeholder warns without an error")
    return 0


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--self-test":
        sys.exit(self_test(sys.argv[2]))
    if len(sys.argv) == 3 and sys.argv[1] == "--mermaid":
        print(mermaid_of(parse(open(sys.argv[2], encoding="utf-8").read())["rows"]))
        sys.exit(0)
    if len(sys.argv) == 2:
        sys.exit(main(sys.argv[1]))
    print(__doc__)
    sys.exit(2)
