# CPU profiling

CLI run reports include `profile`. MCP `project_run_headless` exposes the same
aggregates and newest 32 retained frames, with `profile_frames_truncated` marking
summary trimming. Each telemetry object (`profile`, `network`, `input_devices`)
is capped at 64 KiB; oversized objects become null and are named in
`telemetry_omitted`. Absent optional services are null without an omission entry.

`EngineApp` measures actual CPU wall time with `std::time::Instant`. It retains
the newest 120 simulation ticks by default. This telemetry never changes the
fixed `Time.dt`, `Time.elapsed` or `Time.tick` used by gameplay.

```rust
use engine_core::{EngineApp, Stage};

let mut app = EngineApp::new();
app.set_profile_capacity(240)?;
app.schedule_mut(Stage::Update).add_systems(|| { /* game work */ });
app.run_fixed(300, 1.0 / 60.0)?;
let profile = app.profile();
assert_eq!(profile.frames.len(), 240);
assert_eq!(profile.frames_dropped, 60);
# Ok::<(), engine_core::anyhow::Error>(())
```

`ProfileSnapshot` and its nested records implement `serde::Serialize`. The
snapshot has schema 1 and copies the retained history, so inspecting or exporting
it does not consume measurements. Frames are ordered oldest to newest.

Each frame records its simulation tick, measured `duration_ns`, success status,
executed stages and live entity counts for the simulation and render worlds.
The counts include ECS internal entities, not just authored game objects; they
sum archetype lengths rather than allocated entity slots, so despawns reduce them.
Counting and snapshot serialization happen outside the measured frame interval.
Frame timing begins after startup and advancing simulation time, and covers
Update, PostUpdate (including the fallible service hook), Extract, Render and
tracker maintenance. If a stop request runs Shutdown
inside that tick, that stage is included too.

Stage aggregates include Startup and Shutdown even when they run outside a tick.
Each aggregate records calls, returned failures, total, maximum and most recent
nanoseconds. A failed schedule initialization is recorded with its actual elapsed
time; the original error still propagates and marks the app failed. A partial
frame contains only stages that executed. Rejected deltas and failed startup
produce no invented frame. Panics remain panics and do not promise a completed
profile sample or recovery.

`set_profile_capacity` accepts 0 through `MAX_PROFILE_CAPACITY` (10,000). Shrinking
evicts the oldest samples immediately; zero disables frame retention while
preserving stage aggregates and total frame/failure counts. Invalid capacities
return an error without changing the prior configuration. Counts and nanoseconds
saturate at their integer limits. Retention is bounded independently of run length.

These are **CPU stage measurements**, not GPU timestamps, per-system costs,
allocator statistics, or presentation frame rates. A Render stage can submit GPU
work that finishes later. Desktop input, image capture, host drawing, pacing and
audio device callbacks outside `EngineApp::tick` are not measured here; for the
presentation of a windowed run see [below](#frame-timing-of-a-windowed-run). Project
`NativeScript` callbacks and event delivery run before the core tick and are also
outside these stage measurements. Instrumented
code has clock, counter and retention overhead; use comparable release builds for
performance comparisons. The native `Instant` clock also does not provide a
browser runtime; the WebAssembly CI job checks compilation only.

Run `cargo test -p engine-core --test profiling` for actual elapsed-work,
bounded-retention, resizing, failure, stop and entity-lifetime coverage.

## Frame timing of a windowed run

`ENGINE_FRAME_TIMING=<file>` makes the desktop runner time every presented frame and write a
JSON report when the run ends:

```bash
ENGINE_FRAME_TIMING=timing.json ENGINE_PRESENT_MODE=immediate \
  cargo run --release --manifest-path examples/programmable-world/Cargo.toml --features desktop -- --window
```

Unset or blank turns it off, which costs one `Option` check per hook: no clock is read and no GPU
query exists. The file is created (and truncated) before the window opens, so a bad path fails at
once. It is written when the window closes, the tick limit is reached or the run ends with an
error; killing the process leaves it empty. Headless runs ignore the variable.

Each entry of `frames` is one presented frame, in nanoseconds:

| Field | Measures |
| --- | --- |
| `frame`, `ticks` | Zero-based index, and the fixed ticks run before it |
| `simulation_ns` | CPU time of those ticks without `sync_wait_ns`: input sampling, host services, `Runtime::tick` with its Extract and Render stages, the submission of the particle simulation, accessibility and event capture |
| `sync_wait_ns` | Time the main thread waited for the render thread to finish the previous frame; zero without a [render thread](rendering-architecture.md#render-thread) |
| `extraction_ns` | CPU time of the sprite extraction of the last two ticks, the interpolation and the scene extraction |
| `present_cpu_ns` | CPU time of `present_scene` without the next field: encoding, submission, `present`, waits for a free frame in flight, and the pacing sleeps of frame generation |
| `acquire_wait_ns` | Time `present_scene` blocked acquiring the swapchain image; under vsync most of the frame |
| `gpu_span_ns` | GPU time from the acquire to the end of the frame's drawing. The GPU may idle in between while the CPU still encodes, so this is an upper bound of the GPU work, and close to it only when the GPU is the bottleneck |
| `frame_ns` | Time since the previous frame's `present_scene` returned |
| `input_to_present_ns` | From the first key or mouse press this frame is the first to show, as delivered by the event loop, until `present_scene` returned. Time the press waited in the operating system's queue, and the time to reach the display, are not included |

`context` says what was measured: the adapter, driver, graphics API, present mode and window
size. On DX12 `context.dx12_shader_compiler` names the shader compiler and, for FXC, the reason
([decision](decisions/dx12-shader-compiler.md)); on other APIs it is null.

With a render thread (`pipelined` is true in the report) the phases of one frame overlap those of
its neighbours: `present_cpu_ns` and `acquire_wait_ns` of frame K run beside the first tick of
frame K+1, so the phases of a frame no longer add up to `frame_ns`. `simulation_ns` then leaves out
the Render stage of the last tick, which runs on the render thread before the present and is in
neither field. `ENGINE_PIPELINED=0` and `1` measure one binary both ways.

The last three can be null. `gpu_span_ns` is null without timestamp queries (the optional wgpu
features `TIMESTAMP_QUERY` and `TIMESTAMP_QUERY_INSIDE_ENCODERS`, requested only while timing is
on; `context.gpu_timestamps` tells), for frames drawn by DLSS Frame Generation, and when eight
earlier frames still wait for their result. The GPU work of the particle simulation is outside it.
`frame_ns` is null for the first frame and after a gap (occluded, suspended or resumed window, or a
frame that could not be presented). `input_to_present_ns` is null for a frame without a new press.

`all_frames` and `frames_with_ticks` summarize the same measurements in milliseconds (`count`,
`mean`, nearest-rank `p50`, `p95` and `p99`, `max`). Use `frames_with_ticks` for the simulation
cost: on a display faster than 60 Hz most frames run no tick. Both leave out the first
`warmup_frames` (120) frames. The report keeps the newest 65,536 frames and counts the rest in
`frames_dropped`. `context` names the adapter, driver, backend, present mode and window size at the
end of the run, and `debug_assertions` marks a build whose numbers are no baseline.

Timing adds a few clock reads and two small GPU submissions to each frame. The timestamp features
it requests also turn on the GPU timestamps of the light-cluster pass (`engine.lights.clusters`),
which are written and read back whenever the previous readback has finished. So compare only runs
that both have timing on. The baseline of the render-pipelining work, with its commands, is in the
[render pipelining decision](decisions/render-pipelining.md#baseline).
