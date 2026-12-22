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

The same block turns the [render thread](#render-thread) on with `"render_thread": true`; the
player setting does not cover it.

## The restart rule

The pools are process-global and set once. `Runtime::start` builds them before the
first schedule runs; every host passes through it (desktop runner, packaged and
headless `engine run`, editor play, MCP). A changed setting applies at the next start
of the process. The setting is per process: a second runtime in the same process, such
as a second project opened in one editor session, keeps the first pools. The MCP
server is one long-lived process: its physics and water queries start a runtime, so
the first project queried sets the pools (and, with `auto` on Windows, may restrict
the handler thread) for the life of the server; a later project with a different mode
logs the mismatch warning on every query until the server restarts. When a pool
already exists with a different thread count, or a different mode was applied earlier,
start-up logs a warning and keeps the existing pools; it never panics.

Start-up logs the resolved plan at info level: mode, platform, architecture, each
pool's thread count and core set, the main-thread restriction, the `count(n)` seed and,
for hybrid `auto`, the adaptive profiles. Fallbacks are logged as warnings or notes.
Adaptive profile switches are logged at info level as they happen.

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

- **Hybrid P/E** (Intel 12th gen and later) with at least 4 physical P cores and at
  least 2 E cores: adaptive, see [Adaptive auto](#adaptive-auto-hybrid). The pools start
  at bevy sizing, unpinned, exactly like `all`, and the controller moves between that
  and a paced profile at run time. With fewer than 2 E cores, or on a platform without
  thread affinity (Apple silicon), `auto` is `all`. With fewer than 4 P cores
  (Lakefield 1P+4E) the CPU is treated as uniform.
- **Unequal L3 domains** (AMD X3D dual-CCD): static. The domain with the most L3 is
  treated like P cores: compute gets its logical CPUs - 1 threads, restricted to it; IO
  and async compute are restricted to the other domain(s) at bevy sizing. Sizes within
  10% of each other are equal. A large domain with fewer than 4 physical cores means
  uniform.
- **Equal L3 domains** (ordinary dual-CCD, multi-socket): static. When the largest
  domain has at least 6 physical cores, compute stays inside it (logical CPUs - 1
  threads) and IO and async compute, at bevy sizing, are restricted to the other
  domains (the spec fixes only their sizing; keeping them off the compute domain is
  this implementation's choice, as for unequal domains); with smaller domains the whole
  machine is used as uniform.
- **Uniform** (one core class, one L3 domain), and any shape whose L3 sizes are
  unknown: `all` (bevy default pools, nothing pinned). The frame benchmark found no
  rule that beat the OS scheduler here.
- **Detection failure:** `all`, logged.

For the static L3 rules, on Windows `auto` also restricts the thread doing runtime
start-up (the main thread) to the compute set, with CPU Sets, which later threads do
not inherit. On Linux the main thread stays unrestricted: `sched_setaffinity` is
inherited by threads created afterwards (audio, video decoders, the acoustics service,
ML runtimes), which must keep the process mask. Pool workers restrict themselves from
their own spawn hook (static rules) or are restricted by the controller (adaptive), so
threads created elsewhere keep the process mask. One exception on Linux: a
`std::thread` spawned from inside an IO or async-compute task inherits that pool's
mask (the E cores in the paced profile), because `sched_setaffinity` is inherited.
No engine code does this today; such a thread should set its own placement with
`engine_cpu::pin_current_thread` or `restrict_current_thread`. On Windows, CPU Sets
are not inherited, so the exception does not apply.

### Render thread

A windowed run of the desktop runner with pipelining on presents on a second frame thread,
`engine render`; it is off by default, and a project turns it on with `threading.render_thread`
(see [Project and scene format](project-format.md#manifest) and
[Render architecture](rendering-architecture.md#render-thread)). That thread uses the same cores as the
main thread and the compute pool, so `auto` gives up one compute worker for it, never the last:

| Plan | Compute workers | With a render thread |
| --- | --- | --- |
| `auto`, split or unequal L3 | set size - 1 | set size - 2 |
| `auto`, hybrid, paced | P logical - 1 | P logical - 2 |
| `auto`, hybrid, paced-deep | P physical - 1 | P physical - 2 |
| `auto`, hybrid throughput and uniform; `all` | bevy default, unpinned | unchanged |
| explicit modes | as chosen | unchanged |

The pools are built before the window exists, so the runner announces the thread with
`Runtime::reserve_render_thread` before it starts the runtime, and
`engine_cpu::start_up_with_render_thread` resolves the plan. The thread places itself with
`engine_cpu::enter_render_thread`. Its restriction is the main thread's: the compute set on
Windows, none on Linux, where the threads the GPU driver starts from it would inherit the mask.
The adaptive controller moves it together with the main thread.

## Adaptive auto (hybrid)

On a hybrid CPU the best placement depends on the load, so `auto` measures it. The
frame benchmark (Intel 8P with SMT + 8E, AVX2 build, 3 repetitions) found:

- `compute` scene (pure `par_iter`): `all` 5.07-5.39 ms; compute confined to the P
  cores (15 threads) 10.85 ms; 7 threads 11.95 ms. Using the E cores for frame work
  doubles throughput.
- `memory` scene (512 MiB streamed a frame): about 13 ms in every mode; bandwidth
  bound, the thread count does not matter.
- `game` scene (about 1 ms serial main thread, `par_iter`, saturated background
  pools, 5.333 ms audio-like thread): `all` 4.46 ms mean, 6.70 ms 1% low, 29.1k
  background tasks; compute on P (15 threads) with IO and async compute on E 4.59 ms,
  6.22 ms, 24.4k; the same with 7 compute threads 7.08 ms, 7.96 ms, 37.9k (the most
  background work). Background pools on the P cores (`performance`) collapse: 16 ms
  mean, 40 ms 1% low.

So with little background load unrestricted wins clearly; with heavy background load,
background on E and compute on P gives the best 1% lows, and fewer compute workers
give the background more of the machine; background on P cores is always bad.

### Profiles

| Profile | Compute | IO and async compute | Main thread | Active compute workers |
| --- | --- | --- | --- | --- |
| throughput (start) | unpinned | unpinned | unrestricted | all (nothing parked) |
| paced | P set | E set | P set on Windows, unrestricted on Linux | P logical CPUs - 1 (15 on 8P+SMT) |
| paced-deep | P set | E set | as paced | max(1, P physical cores - 1) (7) |

The compute pool keeps bevy's size (one thread per allowed logical CPU, 24 on 8P+SMT
+8E) in every profile; parking takes the excess out of scheduling instead of
resizing the pool (pools are per process). The paced count matches the measured
15-thread configuration (the main thread occupies the remaining P logical CPU). The
deep floor, P physical cores - 1, is the measured 7-thread configuration that finished
the most background work, and no fewer: below one worker per physical P core (less
the main thread) the P cores would sit partly idle while frames wait.

### Rule

The controller samples once a second: the CPU time of every registered IO and
async-compute thread (background utilization: CPU time used divided by threads x
wall time, 0 to 1) and the frame times since the last sample (mean, and 1% low: the
mean of the slowest 1%).

- throughput -> paced: background >= 0.15 for 2 s.
- paced -> throughput (from either paced profile): background < 0.05 for 5 s.
- paced -> paced-deep (parking on only): background >= 0.70 for 3 s.
- paced-deep -> paced: background < 0.45 for 5 s, or the 1% low under the deeper park
  is more than 10% worse than the paced baseline (mean 1% low of the last 5 paced
  samples); after the latter the deeper park is blocked for 60 s.
- Every profile is held at least 5 s (also after start-up) before any switch.

Threshold basis: the `compute` and `memory` scenes run no background work
(utilization 0.00), while the `game` scene's chains keep every background thread
runnable, so its utilization is bounded only by contention. Unrestricted, the
background threads get little CPU against 24 busy compute workers: the frame
benchmark's 29.1k tasks of 0.5-2 ms over 22 s on 8 threads is about 0.2 in P-core
time, and a short debug run of the phased benchmark on this machine read 0.25. With
the E cores to themselves (paced) the same load read 0.44-0.77 depending on other load
on the host. So 0.15 on is clear of an idle pool and below a saturated one even under
contention, and 0.05 off gives a 3x hysteresis gap. 0.70 for the deeper park means the
background still fills most of its E-core time after getting it, which is when giving
it more of the machine can help. The frame guard exists because the same measurement
shows the deeper park costs frame time (game scene 1% low 7.96 ms against 6.22 ms, 28%
worse): it is kept only where frames hold. These values come from task counts and a
noisy debug run, not from an exclusive release run; the phased benchmark prints the
controller's utilization per phase so they can be tuned.

### Parking and hints

Parking blocks a compute worker in a park task on a condvar, so it takes no work
until released; bevy has no API to stop a worker, and `SuspendThread` would freeze a
worker holding a lock. A worker waiting on a `scope` (every `par_iter`) runs queued
pool tasks itself, so a park task taken there would block the system until a release
that only comes between frames. Park tasks are therefore admitted only in a short
admission window inside `frame_tick`, between frames, when no system runs (with a render
thread, that is the sync point of the two threads, not the start of the tick): once a
sample the controller releases every park, opens admission, spawns park tasks up to
the target, waits until they are parked or 3 ms have passed, and closes admission.
A park task that runs while admission is closed, or on a thread other than a
registered compute worker (such as the main thread), leaves at once; the next window
replaces it. Releasing every park at each window also bounds a park taken by a
worker inside a non-frame `scope` during a window to one sample period. Throughput
releases every parked worker, as does `engine_cpu::suspend_adaptive` (called by
`Runtime::stop`). A task a parked worker had queued with `spawn_local` waits until
release; work-stealing moves everything else. At least one compute worker is never
parked.

Optional ideal-CPU hints (off by default) give each active worker a preferred logical
CPU, round-robin over its profile's set: compute over the P set, background over the
E set (throughput: every allowed CPU, background from the highest id down), parked
workers skipped, refreshed on every switch and sample. Windows uses
`SetThreadIdealProcessorEx`, a hint only; Linux and macOS have no such hint, so
nothing changes there (logged). Hard one-thread-per-core pins are not used:
`physical` measured 27-30 ms 1% lows against about 6 ms for set restriction.

Switches, read once at start-up (environment):

- `ENGINE_CPU_PARKING`: `0`, `off` or `false` turns parking off (paced profiles then
  only restrict; no paced-deep). Default on.
- `ENGINE_CPU_IDEAL_CPU`: `1`, `on` or `true` turns ideal-CPU hints on. Default off.

`engine_cpu::AdaptiveConfig` holds every threshold.

### Wiring and per-OS

Pool threads register at spawn (bevy's `on_thread_spawn`) with a handle usable from
another thread: on Windows a duplicated real thread handle (CPU Sets, group affinity
as fallback, `GetThreadTimes`, ideal processor); on Linux the kernel thread id
(`sched_setaffinity(tid)`, CPU time from `/proc/self/task/<tid>/schedstat`). macOS and
other platforms have no thread affinity, so `auto` is `all` there and no controller
runs. `Runtime::tick`, or `Runtime::frame_boundary` for a host of split ticks, calls
`engine_cpu::frame_tick` each frame, which records the
frame time and samples once a second, and publishes the state as the
`ThreadAffinityStatus` resource (profile, switch count, parked workers, background
utilization); `engine_cpu::adaptive_status` reads it anywhere. The controller is
process-global like the pools: one controller serves every runtime in the process,
the main thread it restricts is the one that last ran `Runtime::start`, and any
`Runtime::stop` suspends it (throughput, nothing parked) for all runtimes until the
next `Runtime::start` resumes it. Today a process runs one runtime, except the MCP
server, whose physics and water queries start and stop short-lived runtimes. Explicit modes (`all`,
`performance`, `efficiency`, `physical`, `count(n)`) are never adaptive.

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
- **Intel macOS** (`x86_64-apple-darwin`, the Intel slice of the universal app
  bundle): `gdt-cpus` does not build for it, so `engine-cpu` has no topology backend
  there. Detection fails with that reason (logged as a warning) and every mode runs as
  `all`: bevy default pools, nothing pinned, no quality-of-service classes. Thread
  counts from explicit modes do not apply on Intel Macs.

## Measurements

Frame-time benchmark: `crates/engine-cpu/tests/frame_bench.rs` (its module
documentation describes the `compute`, `memory` and `game` scenes, the repetitions and
the environment variables).

```text
cargo test --release -p engine-cpu --test frame_bench -- --ignored --nocapture bench_modes
```

Phased benchmark for adaptive `auto`: `crates/engine-cpu/tests/phased_bench.rs`
alternates `compute` and `game` phases (5 s each by default) and reports each phase's
frame mean and 1% low, background tasks and the profile, switch count and parked
workers at its end, for `auto`, `auto-noparking` and `all` by default (`auto-ideal`
adds hints; see its module documentation for the environment variables). With the
5 s off-hold a 5 s `compute` phase ends about when the controller returns to
throughput; `ENGINE_CPU_BENCH_PHASE_SECS=10` shows both profiles within a phase.

```text
cargo test --release -p engine-cpu --test phased_bench -- --ignored --nocapture bench_phased
```

Results (2026-12-20, i7-13700KF 8P+8E, 24 logical CPUs, x86-64-v3 build, exclusive CPU
lease but other machine load present, 3 repetitions):

`frame_bench`, median (min..max), before adaptive `auto` existed (when `auto` was a static
P/E split). Two runs; each row pairs a split with the `all` result of the same run:

| Run | Scene | `all` mean / 1% low | static split mean / 1% low |
| --- | --- | --- | --- |
| A (15 compute threads) | compute | 5.39 / 7.34 ms | 10.85 / 14.26 ms |
| A (15 compute threads) | game | 4.46 / 6.70 (5.43..6.87) ms, 29.1k background tasks | 4.59 / 6.22 (5.42..6.32) ms, 24.4k |
| B (7 compute threads) | compute | 5.07 / 5.97 ms | 11.95 / 14.80 ms |
| B (7 compute threads) | game | 4.41 / 5.58 ms, 29.7k background tasks | 7.08 / 7.96 ms, 37.9k |
| B (7 compute threads) | memory | 12.97 / 13.56 ms | 12.99 / 14.47 ms |

These shaped the adaptive design: unrestricted wins pure compute by about 2x; under
background load the 15-thread split's 1% low was comparable to `all` (overlapping
ranges in run A, worse in run B), so the split is used only while background work is
heavy; fewer compute workers (run B's 7) finished the most background work of the split
variants, the basis for parking.

`phased_bench` (10 s phases, 6 per repetition; rep 2 of `auto-noparking` logged only
4): the external load varied strongly during the run (the same label's compute phase
ranged from 3.5 to 30 ms between repetitions, and labels ran in a fixed order), so it is
not valid as a cross-label performance comparison. It does show the controller acting
on its rules: in most game phases it switched to paced and parked 9 compute workers
(0 for `auto-noparking`); in 3 game phases utilization stayed at 0.11-0.13, below the
0.15 on-threshold, and it stayed in throughput; end-of-phase utilization in paced
phases ranged 0.09-0.78 (the off-threshold is 0.05); it returned to throughput in every
compute phase; and it reached paced-deep (17 parked) once, at utilization 0.78. A clean
cross-label comparison on an idle machine remains open.

### Rerun with the x86-64-v3 baseline (2026-12-21)

`frame_bench` rerun on the branch that made x86-64-v3 the shipping baseline
(`-C target-cpu=x86-64-v3` from `.cargo/config.toml`; see
[Platforms](platforms.md#cpu-requirement-x86-64-v3)), with adaptive `auto`:

```text
ENGINE_CPU_BENCH_FRAMES=2000 ENGINE_CPU_BENCH_SCENES=compute,game \
  cargo test --release -p engine-cpu --test frame_bench -- --ignored --nocapture bench_modes
```

i7-13700KF 8P+8E, 24 logical CPUs, Windows 11, release build, 2,000 timed frames per
scene, 3 repetitions, calibration 4,736 work units per ms. An exclusive CPU, RAM and disk
lease was held, but processes outside the lease (another session's local model on the
GPU, and work started before the lease) kept loading the machine, so treat the spreads,
not single figures, as the result. Median (min..max) over the repetitions:

| Scene | Mode | Compute threads | Mean ms | 1% low ms | 0.1% low ms | Missed audio deadlines | Background tasks |
| --- | --- | --- | --- | --- | --- | --- | --- |
| compute | `auto` | 24 | 6.27 (6.06..6.47) | 9.34 (8.10..12.52) | 11.38 (9.33..19.03) | - | - |
| compute | `all` | default | 6.86 (6.30..6.88) | 11.72 (11.30..13.04) | 15.91 (15.41..18.20) | - | - |
| compute | `performance` | 16 | 7.60 (7.38..7.75) | 10.78 (9.78..13.66) | 11.98 (11.97..16.79) | - | - |
| compute | `efficiency` | 8 | 24.13 (23.71..24.20) | 34.16 (34.09..35.47) | 41.12 (40.53..41.48) | - | - |
| compute | `physical` | 16 | 11.78 (11.74..15.38) | 48.30 (46.87..51.14) | 76.84 (66.58..85.32) | - | - |
| compute | `count(4)` | 4 | 28.94 (27.26..30.47) | 62.73 (56.85..115.46) | 128.22 (90.51..158.48) | - | - |
| game | `auto` | 24 | 4.99 (4.92..5.16) | 9.07 (9.03..9.12) | 13.46 (13.10..14.02) | 17 (10..28) | 32.8k (31.2k..36.8k) |
| game | `all` | default | 4.92 (4.79..5.78) | 8.09 (7.74..14.74) | 10.50 (9.27..19.60) | 10 (5..54) | 32.9k (31.2k..40.6k) |
| game | `performance` | 16 | 5.63 (5.58..8.18) | 13.37 (9.37..16.00) | 19.61 (12.67..22.21) | 78 (19..601) | 35.9k (33.7k..57.9k) |
| game | `efficiency` | 8 | 20.37 (19.91..22.36) | 75.65 (52.26..79.13) | 92.56 (67.38..99.15) | 2 (1..7) | 63.3k (62.0k..70.3k) |
| game | `physical` | 16 | 11.27 (11.06..11.89) | 49.99 (48.74..60.35) | 99.26 (96.62..153.40) | 0 (0..1) | 95.2k (91.1k..95.8k) |
| game | `count(4)` | 4 | 44.86 (40.41..46.09) | 222.25 (188.67..301.60) | 305.81 (230.63..428.15) | 1 (0..3) | 152.8k (152.5k..162.7k) |

`auto` and `all` stay within each other's spread on mean frame time in both scenes;
`auto`'s compute 1% low was lower in two of the three repetitions. No non-baseline (SSE2,
`target-cpu=x86-64`) `frame_bench` table is recorded in this repository: the
2026-12-20 table above measured the earlier static split, not adaptive `auto`, so the
two tables do not isolate the effect of the baseline. A same-machine pair (this command
once with `RUSTFLAGS=` for SSE2 and once with the baseline, on an idle machine) remains
open.
