# Updating swarms inside an ECS system

Use `engine_core::swarm::SwarmSchedule::Batched` for independent agents
stored together in a resource. Pass the mutable slice, `Access::Independent`
and a callback taking the original index and one mutable agent to `step`.
Read shared inputs from an immutable snapshot. The caller must declare
`Access::Conflicting` for shared writes, a shared random stream or any
other visit-order dependency. The API cannot infer hidden side effects.
Serial processing visits agents in ascending index order.

The default is `SwarmSchedule::Serial`. The batched option submits up to
one task per compute worker, capped at 32 and one per 1,024 agents.
It joins inside the calling system. Keep the ECS access declarations
and explicit dependencies such as `.chain()` for subsequent systems.
See [the scheduled example](../../crates/engine-core/tests/swarm.rs).
`Step.execution` reports serial fallback for conflicts, fewer than 2,048
agents or fewer than two initialized workers. The engine retains ownership
of pool initialization.

## CPU comparison

Run `cargo run --release --locked -p engine-core --example opt_swarm_simulation`
for eight ticks with 4,096 agents. Append `-- --full` for 120 ticks at
10,000 and 60,000 agents. Both use two compute workers, seed 42 and
20% then 100% moving agents pursuing a moving target. No GPU is required.
Record the revision, compiler and CPU as in [the replay guide](timings.md).

Each JSON line contains a replay `report` plus `timings` in measured run
order, then frame order. Zero tasks means serial. The union of worker
update intervals gives `simulation_ns`. Overlapping updates count once.
Time outside those intervals contributes to `scheduling_ns`, split into
`dispatch_ns` before submission finishes and `join_ns` afterward. This
includes idle gaps. Dispatch concurrent with simulation counts only toward
simulation. CPU totals also include timing aggregation and the ordered
hash of all agent fields each tick.

Work counts visited agents. The replay records submitted tasks and the
capacity of the pool's result vector in `result_buffer_bytes`. Total
allocation counts and memory peaks remain null without instrumentation.
Any hash mismatch or serial candidate fails
the comparison. Rendering, visibility and material grouping are separate
workloads. Commands and performance remain unverified pending hosted runs.
