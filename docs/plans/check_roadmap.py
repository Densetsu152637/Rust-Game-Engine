"""Check docs/plans/engine-roadmap.md: node table, bodies and Mermaid graph.

Usage: python check_roadmap.py [--self-test] <path-to-engine-roadmap.md>

Checks: every Depends-on ID exists; the graph is acyclic; Mermaid edges equal
the table edges; every table ID has exactly one "## Node <ID>:" body and every
body has a table row; statuses are valid; the Mermaid `class <ids> done|active|blocked`
lines match the table statuses (done -> done, in progress -> active, blocked ->
blocked, pending -> no class). Prints the ready set and the
critical path (longest chain of open nodes, counted in nodes).
"""

import re
import sys

STATUSES = ("pending", "in progress", "done", "blocked")
CLASS_OF_STATUS = {"done": "done", "in progress": "active", "blocked": "blocked", "pending": None}


def parse(text):
    rows = {}
    lines = text.splitlines()
    start = next((i for i, l in enumerate(lines) if l.startswith("| ID | Status | Depends on |")), None)
    if start is None:
        raise SystemExit("ERROR: node table header '| ID | Status | Depends on | ...' not found")
    for line in lines[start + 2:]:
        if not line.startswith("|"):
            break
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        node_id = cells[0].strip("`")
        status = cells[1]
        deps_cell = cells[2]
        deps = [] if deps_cell in ("-", "—", "") else [d.strip().strip("`") for d in deps_cell.split(",")]
        if node_id in rows:
            raise SystemExit(f"duplicate table ID {node_id}")
        rows[node_id] = (status, deps)
    bodies = re.findall(r"^## Node ([a-z0-9-]+):", text, re.M)
    block = re.search(r"```mermaid\n(.*?)```", text, re.S)
    if block is None:
        raise SystemExit("ERROR: no mermaid block found")
    mermaid = block.group(1)
    for line in mermaid.splitlines():
        if "-->" in line and not re.match(r"^\s*[a-z0-9-]+\s*-->\s*[a-z0-9-]+\s*$", line):
            raise SystemExit(f"ERROR: unsupported Mermaid edge (chained or labelled): {line.strip()}")
    edges = set(re.findall(r"^\s*([a-z0-9-]+)\s*-->\s*([a-z0-9-]+)\s*$", mermaid, re.M))
    classes = {}
    duplicates = []
    for ids, name in re.findall(r"^\s*class\s+([a-z0-9,-]+)\s+([a-z]+)\s*$", mermaid, re.M):
        for node_id in ids.split(","):
            if node_id in classes:
                duplicates.append(node_id)
            classes[node_id] = name
    return rows, bodies, edges, classes, duplicates


def class_errors(rows, classes, duplicates):
    """Compare Mermaid class assignments with the table statuses."""
    errors = [f"{n}: assigned more than one Mermaid class" for n in sorted(set(duplicates))]
    for n in sorted(set(classes) - set(rows)):
        errors.append(f"{n}: Mermaid class {classes[n]!r} for a node not in the table")
    for n, (status, _) in sorted(rows.items()):
        expected = CLASS_OF_STATUS.get(status.split(" (")[0])
        actual = classes.get(n)
        if actual != expected:
            errors.append(f"{n}: table status {status.split(' (')[0]!r} needs Mermaid class "
                          f"{expected or 'none'}, found {actual or 'none'}")
    return errors


def main(path):
    text = open(path, encoding="utf-8").read()
    rows, bodies, mermaid_edges, classes, duplicates = parse(text)
    errors = class_errors(rows, classes, duplicates)
    for node_id, (status, deps) in rows.items():
        base = status.split(" (")[0]
        if base not in STATUSES:
            errors.append(f"{node_id}: bad status {status!r}")
        if base == "blocked" and "(" not in status:
            errors.append(f"{node_id}: blocked without a reason")
        for dep in deps:
            if dep not in rows:
                errors.append(f"{node_id}: unknown dependency {dep}")
    table_edges = {(d, n) for n, (_, deps) in rows.items() for d in deps}
    for e in sorted(table_edges - mermaid_edges):
        errors.append(f"edge in table, missing in Mermaid: {e[0]} --> {e[1]}")
    for e in sorted(mermaid_edges - table_edges):
        errors.append(f"edge in Mermaid, missing in table: {e[0]} --> {e[1]}")
    if sorted(bodies) != sorted(set(bodies)):
        errors.append("duplicate node bodies")
    for n in set(rows) - set(bodies):
        errors.append(f"{n}: no node body")
    for n in set(bodies) - set(rows):
        errors.append(f"{n}: body without table row")

    # Acyclicity (Kahn) and topological order.
    indeg = {n: 0 for n in rows}
    for n, (_, deps) in rows.items():
        indeg[n] = len([d for d in deps if d in rows])
    order, queue = [], [n for n, d in indeg.items() if d == 0]
    dependents = {n: [] for n in rows}
    for n, (_, deps) in rows.items():
        for d in deps:
            if d in rows:
                dependents[d].append(n)
    while queue:
        n = queue.pop()
        order.append(n)
        for m in dependents[n]:
            indeg[m] -= 1
            if indeg[m] == 0:
                queue.append(m)
    if len(order) != len(rows):
        errors.append("cycle among: " + ", ".join(sorted(set(rows) - set(order))))

    status_of = {n: s.split(" (")[0] for n, (s, _) in rows.items()}
    counts = {}
    for s in status_of.values():
        counts[s] = counts.get(s, 0) + 1
    print("nodes:", len(rows), counts)
    if errors:
        print("ERRORS:")
        for e in errors:
            print("  " + e)
        return 1
    ready = sorted(n for n, (s, deps) in rows.items()
                   if status_of[n] == "pending" and all(status_of[d] == "done" for d in deps))
    print("ready:", ", ".join(ready))
    # Critical path: longest chain of not-done nodes (weight 1 each).
    best, prev = {}, {}
    for n in order:
        w = 0 if status_of[n] == "done" else 1
        cand = [(best[d], d) for d in rows[n][1]]
        b, p = max(cand) if cand else (0, None)
        best[n], prev[n] = b + w, p
    end = max(best, key=lambda n: best[n])
    path = []
    while end is not None:
        if status_of[end] != "done":
            path.append(end)
        end = prev[end]
    print("critical path (%d open nodes): %s" % (len(path), " -> ".join(reversed(path))))
    print("OK: acyclic, all dependencies exist, Mermaid matches table, "
          "Mermaid classes match statuses, bodies match table")
    return 0


def self_test(path):
    """Negative test: a status/class mismatch injected into the plan must be reported."""
    text = open(path, encoding="utf-8").read()
    rows, _, _, classes, duplicates = parse(text)
    if class_errors(rows, classes, duplicates):
        print("SELF-TEST FAILED: the unmodified plan already has class errors")
        return 1
    pending = next(n for n, (s, _) in rows.items() if s == "pending")
    done = next(n for n, (s, _) in rows.items() if s == "done")
    classes_bad = dict(classes)
    classes_bad[pending] = "active"
    del classes_bad[done]
    errors = class_errors(rows, classes_bad, [done])
    wanted = [f"{pending}: table status 'pending' needs Mermaid class none, found active",
              f"{done}: table status 'done' needs Mermaid class done, found none",
              f"{done}: assigned more than one Mermaid class"]
    missing = [w for w in wanted if w not in errors]
    if missing:
        print("SELF-TEST FAILED: missing errors:", missing)
        return 1
    print("SELF-TEST OK: injected class mismatches are reported")
    return 0


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--self-test":
        sys.exit(self_test(sys.argv[2]))
    sys.exit(main(sys.argv[1]))
