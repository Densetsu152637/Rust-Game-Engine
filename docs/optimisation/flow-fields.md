# Shared weighted grid routes

Call `Grid::flow_field(&goals, budget)` when many starts share one set of
destinations. Sample each agent's current cell with `field.sample(cell)?`.
A reachable step gives the remaining cost, chosen goal and next cell.
At a goal the next cell is the current cell and the cost is zero. Blocked
or disconnected cells return `None`. A game decides whether and how to move.

The reverse search charges the cost of entering the next cell, respects
the grid's diagonal corner rule and breaks ties by row-major goal then
row-major next cell. Duplicate goals are harmless. Blocked goals contribute
no routes. Supply 1 to 1,000,000 in-bounds coordinates.

The field borrows its grid. Finish using it before `Grid::set_cost`, batch
edits and rebuild before querying again. Each reachable cell consumes one
expansion. A budget failure returns `Error::LimitExceeded`. Use the existing
`Grid::find_path` for individual destinations when a full build is too
expensive. Check each search for budget exhaustion before comparing costs.
A* remains the default and may choose different equally cheap steps.

## CPU replay

Run these commands on a hosted runner. No renderer or adapter is required.

```sh
cargo test --locked -p engine-navigation --test flow --example opt_flow_fields
cargo run --release --locked -p engine-navigation --example opt_flow_fields
cargo run --release --locked -p engine-navigation --example opt_flow_fields -- --full
```

The smoke workload uses 64 starts. Full mode repeats at 10,000 and 60,000.
Each of six ticks changes a door in a weighted 16 by 16 grid with two
exits. The door cycles between blocked, cheap and expensive. Starts stay
fixed to isolate routing. The [replay protocol](timings.md) compares ordered
hashes of starts, reachability, minimum costs and chosen goals each tick.
The reference runs A* to both exits and keeps each agent's cheapest path.
The candidate rebuilds one field and samples it for all agents.

Each JSON array element contains a replay report and a flat `routing` array
in measured run and frame order. `update_ns` covers the edit and any field
build. `queries_ns` covers all searches or samples, hashing, path retention
and path disposal. `retained_bytes` counts vector capacities for saved paths
and their outer vector or the field table. `retained_buffers` counts those
heap buffers. Both exclude the common grid, search scratch, allocator overhead
and transient allocations. Process peaks and total allocations are unmeasured.
Compare run ranges on the same host before drawing conclusions. These commands
await hosted verification and no speedup is claimed.
