# Threading: task-pool thread affinity

The engine runs ECS systems and parallel queries on bevy's compute task pool, and
background work on the async-compute and IO pools. The thread-affinity setting decides
how many worker threads each pool gets and which CPU cores they may use, like the
CPU-core options some games offer. The `engine-cpu` crate detects the topology, resolves
the setting to a plan and builds the pools; `engine-project` applies it when a runtime
starts.

## Setting it

- **Project default:** the manifest's `threading.affinity`, default `"auto"` (see
  [Project and scene format](project-format.md)).

  ```json
  "threading": { "affinity": "performance" }
  ```

- **Player override:** the key `engine.threadAffinity` in the player's settings
  (`PersistenceStore::save_settings`, the `settings/preferences` file under the user
  data root). `engine_project::threading::save_player_affinity` writes it from a
  settings menu. An invalid value is logged and the project default applies.

Values: `"auto"`, `"all"`, `"performance"`, `"efficiency"`, `"physical"` or
`{"count": n}` with `n >= 1` (`count(n)` in logs and `AffinityMode::from_str`).
`count(0)` is rejected.

## The restart rule

The pools are process-global and set once. `Runtime::start` builds them before the
first schedule runs; every host passes through it (desktop runner, packaged and
headless `engine run`, editor play, MCP). A changed setting applies at the next start
of the process. The setting is per process: a second runtime in the same process, such
as a second project opened in one editor session, keeps the first pools. The MCP
server is one long-lived process: its physics and water queries start a runtime, so
the first project queried sets the pools (and, with `auto` on Windows, restricts the
handler thread) for the life of the server; a later project with a different mode
logs the mismatch warning on every query until the server restarts. When a pool
already exists with a different thread count, or a different mode was applied earlier,
start-up logs a warning and keeps the existing pools; it never panics.

Start-up logs the resolved plan at info level: mode, platform, architecture, each
pool's thread count and core set, the main-thread restriction and the `count(n)` seed.
Fallbacks are logged as warnings or notes.

## Modes

| Mode | Compute pool | Async compute and IO |
| --- | --- | --- |
| `auto` (default) | chosen from the architecture, below | chosen from the architecture |
| `all` | bevy default: one thread per logical CPU, unpinned | bevy default, unpinned |
| `count(n)` | n threads, each pinned to a distinct logical CPU picked at random from the allowed set (seed logged) | bevy sizing, restricted to the chosen CPUs |
| `performance` | one thread per P logical CPU, restricted as a set to the P cores | bevy sizing, P set |
| `efficiency` | one thread per E logical CPU, restricted as a set to the E cores | bevy sizing, E set |
| `physical` | one thread per physical core, pinned to its first SMT sibling | bevy sizing, restricted to the chosen CPUs |

"Pinned" is hard affinity to one logical CPU. "Restricted as a set" lets the thread
move among the set's CPUs; `performance` and `efficiency` use set restriction so the
scheduler can balance within the class. "bevy sizing" is bevy's default for the
auxiliary pools: a quarter of the allowed logical CPUs, 1 to 4 threads each. Every
pool has at least one thread.

## `auto` per architecture

`auto` classifies the CPUs the process may use (the allowed set):

- **Hybrid P/E** (Intel 12th gen and later, Apple silicon) with at least 4 physical P
  cores: compute gets P physical cores - 1 threads, restricted to the P cores as a set;
  IO gets max(1, E/2) and async compute max(1, E - IO) threads (E = physical E cores),
  restricted to the E cores. With fewer than 2 E cores, IO and async compute share the
  P set. With fewer than 4 P cores (Lakefield 1P+4E) the CPU is treated as uniform.
- **Unequal L3 domains** (AMD X3D dual-CCD): the domain with the most L3 is treated
  like P cores: compute gets its physical cores - 1 threads, restricted to it; IO and
  async compute are restricted to the other domain(s) at bevy sizing. Sizes within 10%
  of each other are equal. A large domain with fewer than 4 physical cores means
  uniform.
- **Equal L3 domains** (ordinary dual-CCD, multi-socket): when the largest domain has
  at least 6 physical cores, compute stays inside it (physical cores - 1 threads) and
  IO and async compute, at bevy sizing, are restricted to the other domains (the
  spec fixes only their sizing; keeping them off the compute domain is this
  implementation's choice, as for unequal domains); with smaller domains the whole
  machine is used as uniform.
- **Uniform** (one core class, one L3 domain), and any shape whose L3 sizes are
  unknown: compute gets physical cores - 1 threads (at least 1), unpinned; IO and async
  compute at bevy sizing, unpinned.
- **Detection failure:** the uniform rule on `available_parallelism`, logged.

On Windows `auto` also restricts the thread doing runtime start-up (the main thread)
to the compute set, with CPU Sets, which later threads do not inherit. On Linux the
main thread stays unrestricted: `sched_setaffinity` is inherited by threads created
afterwards (audio, video decoders, the acoustics service, ML runtimes), which must
keep the process mask. Pool workers restrict themselves from their own spawn hook,
so threads created elsewhere keep the process mask. One exception on Linux: a
`std::thread` spawned from inside an IO or async-compute task inherits that pool's
mask (the E cores under hybrid `auto`), because `sched_setaffinity` is inherited.
No engine code does this today; such a thread should set its own placement with
`engine_cpu::pin_current_thread` or `restrict_current_thread`. On Windows, CPU Sets
are not inherited, so the exception does not apply.

Dedicated threads (audio, decoders, acoustics, ML) keep their own placement;
`engine_cpu::pin_current_thread` and `restrict_current_thread` are there for a later
change that binds them.

## Fallbacks

- `performance` on a CPU with one core class is `all`; with no allowed P cores it falls
  back to `all` with a warning.
- `efficiency` with no E cores falls back to `all` with a warning.
- `count(n)` above the allowed set clamps to its size (warning).
- A process affinity that shares no CPU with the topology uses every CPU (warning).
- Virtual machines and containers: only what the OS reports is trusted. Without SMT
  data every logical CPU is its own physical core; without L3 data the CPU is uniform.

## Per-OS behaviour

- **Windows:** topology from `GetLogicalProcessorInformationEx` (efficiency class,
  processor groups beyond 64 logical CPUs; ids are `group * 64 + index`). Set
  restriction uses CPU Sets (`SetThreadSelectedCpuSets`, cross-group); if that fails,
  hard group affinity (`SetThreadGroupAffinity`) on the group holding most of the set.
  Single-CPU pins use group affinity. The allowed set is the process affinity mask
  (`GetProcessAffinityMask`); a process spanning several groups, or a full primary
  group on a multi-group machine (the Windows 11 default), allows every CPU.
  Limitation: on a machine with more than 64 logical CPUs, an explicit restriction
  to exactly one whole group (Task Manager affinity, `start /affinity`) looks the same
  as that default and is read as unrestricted. CPU Sets outside the restriction then
  have no effect, and hard pins to them fail with a warning; the plan's thread counts
  still apply.
- **Linux:** topology from sysfs (CPU topology, cache sharing for L3 domains). The
  core class comes from `topology/core_type` or `cpu_capacity` where the kernel
  exposes them (ARM big.LITTLE); mainline x86 kernels expose neither, so when no CPU
  is classed Efficiency the perf PMU lists `/sys/devices/cpu_atom/cpus` (E cores) and
  `/sys/devices/cpu_core/cpus` (P cores) decide, which covers Intel hybrids. Without
  either source every CPU is Performance and the CPU is treated as uniform. Restriction
  uses `sched_setaffinity` with the whole set. The allowed set is `sched_getaffinity`
  of the start-up thread, which reflects cgroup cpusets and `taskset`.
- **macOS:** core classes and counts from the `hw.perflevel*` sysctls (P = perflevel0). There is no
  hard affinity: pinning is skipped with a warning and only the thread counts apply,
  plus quality-of-service classes (user-interactive for P-confined pools, utility for
  E-confined pools).

## Measurements

Frame-time benchmark: `crates/engine-cpu/tests/frame_bench.rs` (its module
documentation describes the `compute`, `memory` and `game` scenes, the repetitions and
the environment variables).

```text
cargo test --release -p engine-cpu --test frame_bench -- --ignored --nocapture bench_modes
```

Results: to be recorded from an idle machine under an exclusive hardware lease
(median and min..max over interleaved repetitions).
