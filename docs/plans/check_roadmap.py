"""Check docs/plans/engine-roadmap.md: node table, bodies and Mermaid graph.

Usage: python check_roadmap.py <path-to-engine-roadmap.md>

Checks: every Depends-on ID exists; the graph is acyclic; Mermaid edges equal
the table edges; every table ID has exactly one "## Node <ID>:" body and every
body has a table row; statuses are valid. Prints the ready set and the
critical path (longest chain of open nodes, counted in nodes).
"""

import re
import sys

STATUSES = ("pending", "in progress", "done", "blocked")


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
    return rows, bodies, edges


def main(path):
    text = open(path, encoding="utf-8").read()
    rows, bodies, mermaid_edges = parse(text)
    errors = []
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
    print("OK: acyclic, all dependencies exist, Mermaid matches table, bodies match table")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
