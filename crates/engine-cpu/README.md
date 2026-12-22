# engine-cpu

CPU topology detection, thread pinning and the thread-affinity plan for bevy's
compute, async-compute and IO task pools. Modes, fallbacks and per-OS behaviour are
in [docs/threading.md](../../docs/threading.md).

- `AffinityMode`: `auto` (default), `all`, `count(n)`, `performance`, `efficiency`,
  `physical`; serde as `"auto"` ... or `{"count": n}`.
- `Topology`, `LogicalCpu`, `CoreSet`: plain data (logical to physical core map, P/E
  class, L3 domain and size, Windows processor groups as `group * 64 + index` ids).
- `detect_topology`, `process_allowed_set`: the host topology (through `gdt-cpus`) and
  the CPUs the process may use.
- `resolve(mode, topology, allowed, seed) -> ThreadPlan`: pure; per-pool thread counts
  and one `Pin` (`Free`, `Set`, `Core`) per thread.
- `init_task_pools(plan)`: builds the pools once per process with
  `TaskPoolBuilder::on_thread_spawn` pinning; reports mismatches with pools that
  already exist.
- `start_up(mode)`: detect, resolve, log and build; `engine-project` calls it from
  `Runtime::start`. `start_up_with_render_thread(mode)` leaves a compute CPU to the host's
  render thread, which calls `enter_render_thread()`.
- `pin_current_thread`, `restrict_current_thread`, `apply_pin`: for dedicated threads.

Unsafe code: denied crate-wide, allowed only in `src/windows_ffi.rs`
(`GetProcessAffinityMask`, `GetProcessGroupAffinity`, `GetThreadGroupAffinity`,
`GetThreadSelectedCpuSets`,
`GetSystemCpuSetInformation`), each call with a `SAFETY:` comment.

Tests: `tests/resolve.rs` (recorded topologies, no host access), `tests/mismatch.rs`
(own process), and ignored host tests `tests/host.rs`, `tests/startup.rs` and the
benchmark `tests/frame_bench.rs`.
