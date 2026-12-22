# Render pipelining decision

Design record of roadmap node `render-pipelining-baseline`. It settles how the desktop
runner overlaps the presentation of redraw K with the fixed ticks of redraw K+1, and it
holds the "before" numbers. It is built: the engine-core half in PR #33
(`EngineApp::tick_update`, `tick_extract`, `RenderJob`, `finish_render`), the rest by node
`render-pipelining-thread` (`crates/engine-desktop/src/runner/render_thread.rs` and
`runner/desktop/pipelined.rs`). [Built differently](#built-differently) lists what the code
settled that the design left open or got wrong.

File and line references, and "today", are to the commit that added this record. The
[baseline](#baseline) and the [pipelined rerun](#pipelined-rerun) are measured on one scene;
performance statements beyond those numbers are expectations.

## Decision in short

1. One render thread, `engine render`, owns the renderer and the surface. The main thread
   keeps winit, input, the `Runtime` and the `Arc<Window>`.
2. One packet is in flight. The main thread waits for the previous presentation at the
   **sync point**, which sits between the update half and the extract half of the first tick
   of a redraw.
3. The whole `SceneRenderFrame` and the tick's `RenderJob` cross to the render thread. The
   retained-record delta does not, until measured extraction time justifies it.
4. By design expectation, a press reaches the screen at most one presented frame later than
   today, and only when presentation is the bottleneck. The
   [measured mean](#what-the-numbers-say) is consistent with this; it does not prove the bound.
5. `RunOptions::pipelined` selects it, and is **off by default on every platform**
   ([decision](#default-off)); a game [opts in](#how-a-game-opts-in). `false` runs today's code
   path.
6. The render thread takes one CPU of the `auto` compute set, so the compute worker count of
   the confined plans drops by one.

## Today

Everything runs on the winit main thread, in `DesktopRunner::redraw`
(`crates/engine-desktop/src/runner/desktop.rs:176`):

| Step | Where | Touches |
| --- | --- | --- |
| Bank real time, buy 0..n ticks | `runner/desktop.rs:190-198` | `FramePacer` |
| Per tick: sample input, services, `Runtime::tick` | `runner/desktop.rs:285-345` | simulation world, render world (Extract, Render) |
| Per tick: simulate GPU particles | `runner/desktop.rs:330-333` | **renderer** |
| Last two ticks: extract sprites | `runner/desktop.rs:207-213`, `:276` | simulation world, UI GPU queue |
| Interpolate, extract the scene | `runner/desktop.rs:226-243` | simulation world, UI GPU queue |
| Acquire, encode, submit, present | `window.rs:403-496` | renderer, surface, **render world** |
| Publish renderer status | `runner/desktop.rs:261`, `:113-135` | renderer, simulation world |

`Runtime::tick` calls `EngineApp::tick_with_post_update` in the middle of its own work
(`Runtime::step_world` in `crates/engine-project/src/runtime/lifecycle.rs`): scripts and UI run
before it, collision, audio, triggers and scene transitions after it (`Runtime::tick_inner`).
Extract and Render therefore run inside the tick, not at its end.

Three facts in this table shape the design, because each one is a hidden use of render state
by the simulation side:

- `advance_particles` mutates the renderer once per **tick**, not per frame.
- Every scene or sprite extraction replaces the frame in the shared `UiGpuQueue`
  (`Runtime::push_overlay_draws` in `crates/engine-project/src/runtime/render.rs`), and the UI render features read that
  queue while they encode (`crates/engine-ui-render/src/filter.rs:105`,
  `src/sdf_text.rs:253`, `:268`, `:310`). An extraction during a presentation would give that
  presentation the next frame's UI.
- `engine_cpu::frame_tick` runs at the start of `Runtime::tick`
  (`crates/engine-project/src/runtime/lifecycle.rs`) and parks compute workers in a window in
  which "no system runs" ([Threading](../threading.md#parking-and-hints)). With a render
  thread, Render systems may be running then.

## Where is the sync point?

**Chosen:** on the main thread, after `tick_update` of the first tick of a redraw and before
its `tick_extract`; in a redraw without a tick, before `extract_scene_frame`.

Only extraction conflicts with a presentation in flight: `tick_update` never touches the
render world (`crates/engine-core/src/app.rs:442`), while `tick_extract` refuses to run until
the previous `RenderJob` is back (`app.rs:496-502`), and `extract_scene_sprites` and
`extract_scene_frame` publish to the UI queue. So the order of a redraw with `n` ticks is:

```text
main    | input, tick 1 update | WAIT | extract 1 | tick 1 rest | ticks 2..n | scene | send |
render  | present K ................. | idle                                         | present K+1
```

1. Tick 1: the part of `Runtime::tick` before the core tick, then `tick_update`. This
   overlaps presentation K.
2. **Wait** for the render thread to return its packet: the `RenderJob`, the outcome and the
   status snapshots. Then `engine_cpu::frame_tick` (no system runs on either thread now),
   `finish_render` for K, and the status publication.
3. `tick_extract` of tick 1, the rest of tick 1, and the ticks after it. The `RenderJob` of
   every tick but the last runs in place with `RenderJob::run` and `finish_render`, so each
   tick still runs its Render stage once, in order.
4. `extract_scene_sprites` and `extract_scene_frame`, as today, then send the packet.

Details that follow from this order:

- **More than one tick in a redraw:** only the first tick's update overlaps. The render world
  is a change-driven snapshot, so each extraction needs the previous one's trackers cleared
  (`app.rs:529`, `:597`) and cannot be skipped. Several ticks per redraw happen when frames
  are slower than 1/60 s; if the measurements show that case to matter, a second render world
  is the next step, not a later sync point.
- **No tick in a redraw** (a display faster than 60 Hz): there is no work to overlap except
  extraction, so the main thread waits first and extracts second.
- **One clock for the blend.** The blend factor is `step.alpha`, taken at the start of the
  redraw, whether or not the redraw ran a tick, as in place. The wait then makes every frame
  older by about the same amount, and the drawn times are as evenly spaced as the redraws. An
  earlier version of this record read the clock after the wait in a redraw without a tick only:
  at 120 Hz with vsync every second frame then repeated the motion phase of the one before it.
- **The wait is bounded.** The main thread owns the message pump, and on Windows DXGI can
  send messages to the window's thread from `Present` or `ResizeBuffers` (for full-screen swap
  chains Microsoft's DXGI documentation warns against a message thread that waits for the render
  thread; not reproduced here). A wait that
  exceeds 30 s, the existing GPU wait limit (`crates/engine-render-wgpu/src/context.rs:368`),
  ends the run under the [timeout rule](#errors-stops-and-shutdown), which never waits for that
  packet again. The thread node must test resize and minimise during load on DX12.

Alternatives:

| Alternative | Why not |
| --- | --- |
| Sync at the start of the redraw | Simplest, but nothing overlaps except event handling |
| Sync after all ticks | Every tick but the last would extract while K renders; needs a second render world and render schedule |
| No sync, triple-buffered snapshots | Most overlap, but two more render-world copies, dropped or repeated frames, and more latency |

## What moves to the render thread?

**Chosen:** the `GpuRenderer` and the `wgpu::Surface` live there. Each packet carries owned
data only:

| In the packet | Why |
| --- | --- |
| `SceneRenderFrame` | Already owned and `Arc`-based for meshes, textures and shaders (`crates/engine-project/src/rendering3d.rs:1565`) |
| `RenderJob` | The render world and the Render stage; render features read the world (`window.rs:403`) |
| `Vec<ParticleFrame>`, one per tick since the last packet | `advance_particles` must run once per tick, in order, before the draw |
| History reset flag | Replaces the direct `reset_temporal_history` call (`runner/desktop.rs:251`) |
| Resize or suspend, new surface | Replaces `host.resize` in the window events (`runner/desktop/events.rs:137`, `:194`, `:201`) |

The render thread applies resizes, simulates the particle ticks, runs `RenderJob::run`, then
`present_scene`, and returns the job with the result and clones of the statuses
`publish_upscaler_status` copies today. Statuses therefore reach the simulation one presented
frame later; they are diagnostics and never drive the engine's own simulation.

A redraw that presents nothing (occluded, suspended) sends no draw: the main thread runs the
job in place, and the particle ticks go in a packet without a scene, so they do not pile up.

**The job over redraws without a tick.** `finish_render` puts the render world back into the
app and only `tick_extract` can lend it again (`app.rs:695`), so the runner keeps the returned
job and sends the same one with the next packet; `RenderJob::run` runs once
(`app.rs:1014-1017`), so the Render stage does not repeat. The runner still has to notice a
failure or stop at once, so it calls `finish_render` immediately when `job.run()` reports a
failure or the job's `RuntimeControl` has a stop request, and otherwise just before the next
`tick_extract`. No engine-core change is needed.

**Scene or delta.** The roadmap names the retained records and `ExtractionDelta`
(in `crates/engine-project/src/runtime/retained.rs`) as the unit a render thread could
receive. Sending the whole frame is chosen first:

- The delta names entities; it does not carry their records. A consumer needs a second copy of
  all records, the mesh bounds and the culler on the render thread, which is a second owner of
  the culling rules.
- It covers 3D meshes only. Sprites, UI, world text and lights are rebuilt each frame.
- What it saves on the main thread is the clone of the drawn records and the culling, which
  `extraction_ms` now measures.

**Revisit** when `extraction_ms` p50 exceeds 10 % of `frame_ms` p50 in a scene that matters.
This changes the thread node's checklist item "`ExtractionDelta` consumer"; see
[Consequences](#consequences-for-render-pipelining-thread).

**DLSS.** `GpuRenderer` is not `Send` with the `dlss` feature: `engine_dlss::Context` holds an
`Rc` (`crates/engine-dlss/src/native/context.rs:47`) because NGX is not thread-safe
([DLSS](../dlss.md)). The render thread therefore **builds** the `GpuRenderer` itself from the
`Send` parts (`GpuContext`, `UpscalerDevice`, limits, features), uses it and drops it. The NGX
context is created on first use (`crates/engine-desktop/src/renderer/super_resolution.rs:167`),
so its whole life stays on that thread. Keeping the renderer on the main thread and moving only
command encoding was rejected: `present_scene` interleaves uploads, submissions and presents.

**Frame generation and pacing.** `present_scene` sleeps between generated frames
(`window.rs:417`, `:422`). On the render thread those sleeps stop blocking the simulation. The
`PresentPacer` moves with the surface and keeps measuring the interval between real presents.
`FramePacer` and `FrameHistory` stay on the main thread.

## Errors, stops and shutdown

- **Render error:** the presentation's `Result` returns with the packet; the main thread ends
  the run with it at the sync point, which is within one presented frame. The Render stage's
  error comes from `finish_render`.
- **Stop request in the Render stage:** taken at the same point, as above.
- **Stop request in the first half of a tick** (game code in Update, a script, a host service):
  ends the tick's stages at once, but the app's Shutdown stage runs in `tick_extract`, after the
  frame in flight came back. Only after a
  [timeout](#errors-stops-and-shutdown) can a Shutdown system run beside a presentation.
- **Panic on the render thread:** the return channel disconnects. The main thread joins the
  thread and reports the panic as an error. The lent job is lost, so the app can only shut
  down, which `Runtime::stop` still does (`app.rs:909-914`).
- **Shutdown order:** wait for the packet, `finish_render`, `Runtime::stop`, then tell the
  render thread to wait for the GPU, drop the renderer and surface, report that it is done, and
  exit; join it after that report; then `after_gpu_idle` of the services. This keeps today's
  order (`runner/desktop.rs:78-92`). Both waits are bounded: 30 s for the packet, and 60 s for
  the report, because the GPU wait inside it may itself take 30 s.
- **Timeout of any of these waits:** the render thread counts as stuck, possibly in a call that
  needs the main thread's message pump, so nothing may wait for it again. The main thread
  1. records the timeout as the run's error, marks the render thread as lost, and leaves the
     event loop; no later event or redraw sends to the thread or waits for it;
  2. treats the lent job as lost, as after a panic: no `finish_render`, only `Runtime::stop`;
  3. drops its channel ends and the `JoinHandle` without joining, which detaches the thread. The
     thread keeps the renderer, the surface and its `Arc<Window>`, so nothing is freed under it.
     If its call returns after all, it finds the channel closed, drops them and exits;
  4. skips the GPU wait, still calls `after_gpu_idle` of the services, as today when the GPU wait
     fails, and returns the error. A detached thread ends with the process at the latest.

## What does it cost in latency?

One presented frame at most. Today a press is read, simulated, extracted and presented in one
redraw. Pipelined, the press is read while presentation K may still be running, and its frame
cannot start before K ends. The added delay is `max(0, presentation K - tick 1 update)`:

- **Simulation-bound:** the render thread is idle when the packet arrives. Nothing is added.
- **Presentation-bound, vsync included:** up to one presented frame.

One packet in flight, and no queue of frames, keeps it at that bound. The surface's
`desired_maximum_frame_latency` (`window.rs:236`) stays unchanged, so the GPU queue does not
grow. The comparison number is `input_to_present_ms` below, plus an external input-to-photon
measurement.

## The `pipelined` flag

`RunOptions` (`crates/engine-desktop/src/runner.rs:35`) gains `pipelined: bool`. Its default is
`false` on every platform. `ENGINE_PIPELINED=0` or `1` overrides it, so one binary can be
measured both ways.

### How a game opts in

- The project manifest says so: `"threading": { "render_thread": true }`
  ([Project format](../project-format.md#manifest)). A manifest without the field leaves it off.
  Use it for a game with a heavy simulation, and measure both ways; the cost is
  [about one refresh of input delay](#default-off).
- The generated entry point (`engine_tooling::runtime_entry::run`) passes the setting to the
  runner, so `engine run` and every package honour it.
- A game that calls `engine::desktop::run` itself passes the option, as the template does:
  `RunOptions { pipelined: runtime.project().threading.render_thread, ..Default::default() }`.
- `ENGINE_PIPELINED=0` or `1` in the game's environment overrides the setting, under
  `engine run` too.
- Editor play sets `ENGINE_PIPELINED=0` for the game it starts, so no way turns the thread on
  under it.

Until node `project-render-thread-option` the launcher forced the thread off for `engine run` as
well, only because both share `RunningGeneration`. The reason, one thread to unwind when another
generation takes over, does not hold there: `engine run` starts one process, waits for it to end
and never replaces it, and the runner's [bounded shutdown](#errors-stops-and-shutdown) is the one
a package uses. The launcher now names the difference, `GenerationRole`.

`false` is not a render thread that the main thread waits for: it is today's code path, with
`Runtime::tick` and `EngineApp::tick_with_post_update` unchanged. Who uses it:

| Host | Why `false` |
| --- | --- |
| Headless runs | `run_headless` has no renderer (`runner/headless.rs:12`); the flag is ignored |
| Screenshots | Drive `Runtime::tick` and `extract_scene_frame` directly (`crates/engine-tooling/src/runtime_entry/screenshot.rs:112-145`) |
| Tests | Deterministic order; the thread node adds tests that turn it on |
| Editor play | One thread to unwind after a crash or a reload. The launcher (`RunningGeneration` with `GenerationRole::Replaceable`) sets `ENGINE_PIPELINED=0`, so neither the project setting nor an inherited variable turns the thread on |

Both settings give the same simulation: ticks run in the same order with the same inputs, and
only statuses and stop requests flow back. The thread node proves it with a state hash.

## How is the separation enforced?

By types, not by convention:

- The packet is `'static` and owned. `RenderJob` borrows nothing from the app, and render
  systems cannot capture a borrow of the simulation world; the compile-fail doctest and its
  control are in `crates/engine-core/src/app.rs:877-903`.
- `Runtime` holds `RefCell` and `Cell` caches (the `Runtime` struct in `runtime/mod.rs`), so it is not `Sync` and
  no `&Runtime` can reach another thread.
- The main thread has no `GpuRenderer` in pipelined mode. The runner's surface becomes an enum
  of "in place" (a `WindowSurface`) and "pipelined" (the window, a sender and a receiver), so
  code that needs the renderer does not compile against the second.
- The render thread calls no winit `Window` method, except `pre_present_notify` on Linux: its
  `Arc<Window>` field for that call exists only under `cfg(target_os = "linux")`. See macOS.
- The thread node adds a compile-time `Send` assertion for the packet type.

What types cannot catch is state shared through `Arc<Mutex<..>>`. The one the simulation side
writes during a frame is `UiGpuQueue`, and the sync rule covers it. A new one must be written
only between the sync point and the send.

## macOS

`wgpu::Surface` and `SurfaceTexture` are `Send` (asserted in wgpu 30.0.1,
`src/api/surface.rs:268`, `src/api/surface_texture.rs:17`), so the program compiles. Three
runtime rules differ off the main thread:

- winit 0.30.13 returns `HandleError::Unavailable` for the raw window handle
  (`src/platform_impl/macos/window.rs:54-62`), so `create_surface` for a lost surface
  (`window.rs:475`) fails there.
- winit window methods such as `inner_size` run on the main thread and block the caller
  (`maybe_wait_on_main`, same file `:45`). Called by a render thread the main thread is waiting
  for, they deadlock.

- `pre_present_notify` (`window.rs:495`) deadlocks the same way. It goes through
  `maybe_queue_on_main`, which on macOS does not queue but calls `maybe_wait_on_main` (same file
  `:40-43`), although the method it then runs is empty (`macos/window_delegate.rs:921`).

So on every platform the render thread reports a lost surface and the **main thread**
recreates it and sends it over, and sizes travel in the packet. On macOS and Windows the render
thread makes **no** `Window` call: `pre_present_notify` is compiled out there, which loses
nothing because it is empty on both (`windows/window.rs:161`).

On Linux the render thread keeps calling it directly before `present`. There it does not wait
for the main thread; on Wayland it requests the frame callback that paces redraws
(`linux/wayland/window/mod.rs:301`). Calling it from the main thread before the send was
rejected: winit holds back redraws until that callback arrives
(`linux/wayland/event_loop/mod.rs:486`), and it arrives only after a commit, so a packet whose
present is skipped (surface lost, outdated or timed out) could stop the redraws.

Turning `pipelined` on is unverified on macOS until this check passes on real hardware: a
windowed release run with `ENGINE_PIPELINED=1` for 10 minutes, with live resize, full screen,
minimise and moving between displays, and no error, hang or frozen image. CI has no macOS
display to run it on.

## Thread placement

The render thread is a frame thread like the main thread, so it belongs on the same cores as the
compute pool and must not compete with a worker for its CPU.

| Plan | Compute workers today | With a render thread |
| --- | --- | --- |
| `auto`, split or unequal L3 | set size - 1 (`crates/engine-cpu/src/auto.rs:182`) | set size - 2 |
| `auto`, hybrid, paced | P logical - 1 (`auto.rs:124`) | P logical - 2 |
| `auto`, hybrid, paced-deep | P physical - 1 (`auto.rs:125-128`) | P physical - 2 |
| `auto`, hybrid throughput and uniform; `all` | bevy default, unpinned | unchanged |
| `performance`, `efficiency`, `physical`, `count(n)` | as chosen | unchanged; an explicit choice wins |

Every count stays at least 1. The controller gets a `Render` thread kind that follows the main
thread's rule (`crates/engine-cpu/src/adaptive/controller.rs:155-165`): restricted to the
compute set on Windows, unrestricted on Linux, where the GPU driver's threads would inherit the
mask.

The pools are built in `Runtime::start`, before the window exists
([Threading](../threading.md#the-restart-rule)), so the runner has to say before it starts the
runtime that a render thread will run. Both threads run schedules on the one compute pool, so
one side's `scope` can execute the other's tasks; the timings will show whether that matters.

## Built differently

- **A third limit.** Building the renderer and the first packet have 120 s each, not 30 s: both
  compile shaders, which takes longer than any later frame on a cold driver cache. From the
  second packet on the limits are the 30 s and 60 s above.
- **Frames before the first tick.** There is no `RenderJob` to send then, but render features
  still read the render world. The packet carries the world itself, taken out of the app, and
  the sync point puts it back before anything is extracted.
- **The surface is configured on the main thread** before the `Send` parts, the configured
  surface among them, move to the render thread, which builds only the renderer.
- **An occluded or minimised window** runs the held job on the main thread and keeps it, so the
  first visible redraw without a tick can still draw with it.
- **A failure in the first half of a tick** (`Runtime::tick_update`) does not stop the runtime,
  unlike `Runtime::tick`: the frame is still in flight. The runner ends the run, which takes the
  frame back first.
- **A stop request in the first half of a tick** no longer runs the Shutdown stage inside
  `EngineApp::tick_update`, as PR #33 did: `tick_extract` runs it. The in-place tick is unchanged.
- **After a stop** nothing more is presented. In place, the redraw in which a system asked for the
  stop still presents its frame.
- **Dropping the main thread's end** without the shutdown order, as a panic there does, closes the
  channel and detaches the render thread; it drops the renderer and ends by itself.
- **The first half of a tick must not write what a presentation reads.** Host services
  (`HostService::before_tick`) run in it: they may not extract a frame or write to
  `EngineApp::render_world_mut`, which is a placeholder while a job is lent.

| Way out | Released by | Test |
| --- | --- | --- |
| Render thread panics | its sender drops, `wait` joins and reports | `a_panicking_render_system_ends_the_run_with_its_message`, `a_panic_reaches_the_waiting_main_thread_after_the_presenter_is_dropped` |
| Presentation or device error | the packet returns with it | `a_presentation_error_ends_the_run_at_the_next_sync_point`, `a_presentation_error_returns_the_world_and_leaves_the_thread_usable` |
| Render stage fails or asks to stop | the job returns with it | `a_failing_render_stage_ends_the_run_at_the_next_sync_point`, `a_stop_from_the_render_stage_ends_the_run_at_the_next_sync_point` |
| Update, a script or a service asks to stop | the sync point, then Shutdown in `tick_extract` | `a_stop_from_update_shuts_down_after_the_frame_in_flight`, `a_stop_during_the_update_half_shuts_down_after_the_lent_frame_returns` |
| Render thread stuck in a packet | the 30 s limit; detached | `a_render_thread_that_keeps_its_packet_ends_the_run_without_a_second_wait` |
| Render thread stuck at the end | the 60 s limit; detached | `a_render_thread_that_never_reports_done_ends_the_run_with_the_timeout` |
| Renderer cannot be built | the `Ready` answer, or the panic | `a_renderer_that_cannot_be_built_fails_the_start` |
| Run ends with a packet in flight | taken back first | `ending_the_run_takes_back_the_frame_in_flight_before_the_runtime_stops` |
| Main thread fails before the sync point | taken back first | `a_failing_update_ends_the_run_after_the_frame_in_flight` |
| Main thread panics or drops its end | the closed channel | `a_main_thread_panic_releases_the_render_thread`, `dropping_the_main_threads_end_ends_an_idle_and_a_busy_thread` |

## Consequences for `render-pipelining-thread`

For root to put into the plan:

- **More owned paths.** `crates/engine-project/src/runtime/lifecycle.rs` (split `Runtime::tick`
  into an update half and an extract half around `Runtime::step_world`),
  `crates/engine-project/src/threading.rs`
  (the render-thread request and the moved `frame_tick`) and
  `crates/engine-desktop/src/window.rs` (surface ownership and recreation) are needed.
- **`ExtractionDelta`:** replace the checklist item by the revisit rule above, or keep it as its
  own node after the numbers exist.
- **Two pull requests.** (1) `Runtime` split, `engine-cpu` placement and moved `frame_tick`, with
  behaviour unchanged at `pipelined: false`. (2) The render thread, the flag, errors, DLSS and
  the measurements. Together they would likely pass the 1,500 lines at which the node's own
  notes ask for a split.
- **Tests:** the state hash with the flag on and off; a stop, an error and a panic from the
  render side, each ending the run within one presented frame; a render side that never returns
  its packet, and one that never reports done at shutdown, each (with a short limit injected)
  ending the run with the timeout error, with `Runtime::stop` and `after_gpu_idle` called once and
  no second wait or join; one Render stage and one particle
  step per tick for 0, 1 and 3 ticks per redraw; the UI frame belonging to its scene frame.

Rollback is the flag: `false` is the old path until a later release removes it.

## Risks

| Risk | Handling |
| --- | --- |
| Message-pump deadlock on Windows | Bounded wait, then the timeout rule: stop without a second wait or a join; resize tests on DX12 and Vulkan |
| Compute workers parked while Render systems run | `frame_tick` moves to the sync point |
| No gain in small scenes: the hand-off costs more than it saves | [Measured](#what-the-numbers-say) on one small scene; the flag stays |
| Latency felt in vsync play | One packet in flight; before and after numbers |

## Baseline

**Status: measured on 2026-12-22**, baseline (`ENGINE_PIPELINED=0`) and pipelined
(`ENGINE_PIPELINED=1`) on one binary of commit `cba1f613`. The external input-to-photon latency
and macOS are not measured.

Conditions: RTX 5080, driver 621.47, Vulkan, 1280 x 720 physical pixels, display scaling 100 %,
239 Hz display, exclusive machine lease with 8-12 % background CPU. Deviations from the
procedure below:

- `immediate` runs lasted 12 s instead of 30 s, and `fifo` runs 36 s instead of 60 s, with 110
  or more presses each.
- Runs with pipelining off and on alternated.
- A script posted the Tab presses to the window; they were not typed.

### Setup

- Commit: one for both settings (see the conditions above). Machine: RTX 5080 desktop, driver recorded by the run.
- Scene: `examples/programmable-world`, unmodified: one directional light, four lit cubes,
  physics, animation, navigation and the HUD.
- Window: 1280 x 720 **physical** pixels. The runner opens twice the scene's 640 x 360 logical
  size, scaled by the display, so set Windows display scaling to 100 % and do not resize. Check
  `context.window` in the file.
- Release build (`debug_assertions` must be `false` in the file), default backend, no
  `ENGINE_HDR*` variable, HDR off, exclusive GPU and CPU lease, other GPU programs closed.
- Three runs per present mode. Report the median run by `frame_ms.p50`.

### Commands

From the repository root in Git Bash:

```bash
export CARGO_TARGET_DIR=F:/Build-Targets/render-pipelining-baseline
OUT=F:/Build-Targets/render-pipelining-baseline/timing
mkdir -p "$OUT"
cargo build --release --manifest-path examples/programmable-world/Cargo.toml --features desktop
EXE="$CARGO_TARGET_DIR/release/programmable-world.exe"

# Throughput: no vsync. Let each run go for 30 s, hands off, then close the window.
for run in 1 2 3; do
  ENGINE_PIPELINED=0 ENGINE_PRESENT_MODE=immediate \
    ENGINE_FRAME_TIMING="$OUT/immediate-$run.json" "$EXE" --window
done

# Latency: vsync, as players run it. For 60 s press Tab about twice a second at an uneven
# rhythm (at least 100 presses), then close the window.
for run in 1 2 3; do
  ENGINE_PIPELINED=0 ENGINE_PRESENT_MODE=fifo \
    ENGINE_FRAME_TIMING="$OUT/fifo-$run.json" "$EXE" --window
done
```

Close the window with its close button: the file is written on a clean exit, and Ctrl+C leaves
it empty.

Print the table cells (mean / p50 / p99 in ms):

```bash
python - "$OUT"/*.json <<'PY'
import json, sys
KEYS = ["simulation_ms", "sync_wait_ms", "extraction_ms", "present_cpu_ms", "acquire_wait_ms",
        "gpu_span_ms", "frame_ms", "input_to_present_ms"]
for path in sys.argv[1:]:
    report = json.load(open(path))
    print(path, report["context"], "debug:", report["debug_assertions"],
          "pipelined:", report["pipelined"])
    for group in ("all_frames", "frames_with_ticks"):
        summary = report[group]
        print(" ", group, "frames", summary["frames"], "ticks", summary["ticks"])
        for key in KEYS:
            s = summary[key]
            print("   ", key, "-" if s is None else
                  f"{s['mean']:.3f} / {s['p50']:.3f} / {s['p99']:.3f} (n={s['count']})")
PY
```

### Frame timings

Mean / p50 / p99 in ms of the median run by `frame_ms.p50`, from `frames_with_ticks` unless the
row says otherwise. "Off" is the baseline, "on" is pipelined.

| Measurement | `immediate` off | `immediate` on | `fifo` off | `fifo` on |
| --- | --- | --- | --- | --- |
| Fixed ticks (`simulation_ms`) | 0.351 / 0.342 / 0.493 | 0.375 / 0.357 / 0.594 | 0.354 / 0.349 / 0.462 | 0.351 / 0.348 / 0.436 |
| Wait for the render thread (`sync_wait_ms`) | 0.000 / 0.000 / 0.000 | 2.005 / 1.953 / 2.627 | 0.000 / 0.000 / 0.000 | 3.729 / 3.741 / 4.542 |
| Scene extraction (`extraction_ms`) | 0.135 / 0.133 / 0.230 | 0.149 / 0.139 / 0.291 | 0.137 / 0.136 / 0.185 | 0.147 / 0.143 / 0.186 |
| `present_scene` CPU time (`present_cpu_ms`) | 2.411 / 2.361 / 2.975 | 2.333 / 2.287 / 3.006 | 2.341 / 2.315 / 2.851 | 2.372 / 2.330 / 2.965 |
| Swapchain wait (`acquire_wait_ms`) | 0.018 / 0.017 / 0.043 | 0.017 / 0.015 / 0.047 | 1.379 / 1.406 / 2.101 | 1.574 / 1.607 / 2.294 |
| GPU span (`gpu_span_ms`, an upper bound) | 2.224 / 2.192 / 2.780 | 2.153 / 2.113 / 2.927 | 2.157 / 2.133 / 2.864 | 2.158 / 2.129 / 2.799 |
| Frame time (`frame_ms`) | 2.966 / 2.925 / 3.551 | 2.645 / 2.605 / 3.311 | 4.279 / 4.252 / 5.098 | 4.231 / 4.219 / 5.013 |
| Frame time, `all_frames` | 2.516 / 2.430 / 3.364 | 2.427 / 2.370 / 3.067 | 4.167 / 4.156 / 4.920 | 4.167 / 4.152 / 4.958 |

Window, driver and backend (`context`): 1280 x 720, NVIDIA 621.47, Vulkan, in every column.

p50 in ms of each of the three runs, in run order:

| Measurement | `immediate` off | `immediate` on | `fifo` off | `fifo` on |
| --- | --- | --- | --- | --- |
| `simulation_ms` | 0.358, 0.333, 0.342 | 0.339, 0.343, 0.357 | 0.349, 0.345, 0.345 | 0.348, 0.347, 0.344 |
| `sync_wait_ms` | 0.000, 0.000, 0.000 | 1.916, 2.020, 1.953 | 0.000, 0.000, 0.000 | 3.741, 3.755, 3.776 |
| `extraction_ms` | 0.137, 0.131, 0.133 | 0.135, 0.135, 0.139 | 0.136, 0.133, 0.132 | 0.143, 0.142, 0.142 |
| `present_cpu_ms` | 2.416, 2.303, 2.361 | 2.244, 2.352, 2.287 | 2.315, 2.312, 2.337 | 2.330, 2.401, 2.318 |
| `acquire_wait_ms` | 0.018, 0.017, 0.017 | 0.015, 0.015, 0.015 | 1.406, 1.362, 1.378 | 1.607, 1.535, 1.637 |
| `gpu_span_ms` | 2.212, 2.093, 2.192 | 2.064, 2.189, 2.113 | 2.133, 2.122, 2.134 | 2.129, 2.197, 2.110 |
| `frame_ms` | 3.005, 2.839, 2.925 | 2.541, 2.639, 2.605 | 4.252, 4.210, 4.253 | 4.219, 4.197, 4.228 |
| `frame_ms`, `all_frames` | 2.479, 2.329, 2.430 | 2.326, 2.439, 2.370 | 4.160, 4.156, 4.152 | 4.158, 4.151, 4.152 |

### Input to photon

`fifo`, `all_frames`; mean / p50 / p99 in ms of the median run by `frame_ms.p50`.

| Measurement | off | on |
| --- | --- | --- |
| Press to present (`input_to_present_ms`) | 10.540 / 8.626 / 17.157 | 14.904 / 16.249 / 21.326 |
| Press to present, p50 of each run | 8.947, 8.626, 8.587 | 12.535, 12.726, 16.249 |
| Input to photon, external | not measured (no camera or PresentMon) | not measured (no camera or PresentMon) |

`input_to_present_ms` starts when the event loop delivers the press and ends when `present`
returns. It misses the time a press waits in the operating system's queue while the main thread
is blocked, and everything after `present`: the GPU queue, the compositor and the display. It is
the like-for-like number for the pipelined rerun, not the input-to-photon latency.

The photon number needs an outside observer. Use one and name it in the table:

- **PresentMon 2.x** (Intel, ETW-based): its click-to-photon column estimates the time from a
  mouse click to the screen update of the frame that follows, without the panel's own response.
  Capture `programmable-world.exe` for 60 s in `fifo` while clicking ADD SCORE at least 100
  times, and check the option and column names of the installed version with `--help`. It also
  reports GPU busy time; record it too, because `gpu_span_ms` is only an upper bound.
- **A high-speed camera** (240 frames per second or more) filming the mouse button and the SCORE
  text, which changes on the click: 20 clicks, count frames.

Copy both tables to the Outcome of `render-pipelining-baseline`.

### Pipelined rerun

`render-pipelining-thread` repeats the same commands with `ENGINE_PIPELINED=1` and other file
names; the baseline runs keep `ENGINE_PIPELINED=0` explicit, although the option is now off by
default. The results are in the tables above.

```bash
for run in 1 2 3; do
  ENGINE_PIPELINED=1 ENGINE_PRESENT_MODE=immediate \
    ENGINE_FRAME_TIMING="$OUT/pipelined-immediate-$run.json" "$EXE" --window
done
for run in 1 2 3; do
  ENGINE_PIPELINED=1 ENGINE_PRESENT_MODE=fifo \
    ENGINE_FRAME_TIMING="$OUT/pipelined-fifo-$run.json" "$EXE" --window
done
```

The frame-time check of the node, on `frames_with_ticks` p50 of the `immediate` runs: `frame_ms`
is at most `max(simulation_ms + extraction_ms, present_cpu_ms + acquire_wait_ms) + sync_wait_ms`
plus 10 %. Measure input to photon in `fifo` with the same tool, once per setting.

### What the numbers say

- With `immediate` presentation, frames with ticks have a `frame_ms` p50 of 2.925 ms off and
  2.605 ms on. Over all frames it is 2.430 ms and 2.370 ms, and the ranges of the three runs
  overlap.
- The frame-time check of the node, stated for `immediate` presentation, passes with pipelining
  on: 2.605 ms against a limit of 4.681 ms.
- With `fifo` presentation the frame time is unchanged.
- Press-to-present in `fifo`, pooled over all presses of the three runs of each setting:

  | | n | mean | quartiles (25 / 50 / 75 %) | p95 |
  | --- | --- | --- | --- | --- |
  | off | 356 | 10.37 ms | 7.61 / 8.86 / 15.91 ms | 16.81 ms |
  | on | 344 | 14.33 ms | 8.83 / 13.26 / 17.09 ms | 20.82 ms |

  The mean rises by 3.96 ms (95 % interval +/- 0.69 ms), about one refresh of the 239 Hz display
  (4.2 ms). The values cluster in steps, so the per-run medians in the
  [input to photon](#input-to-photon) table jump between steps (their rise is 3.6 to 7.7 ms per
  run); the pooled mean is the figure to use. It is consistent with the design expectation of at
  most one presented frame, but does not prove it.
- The scene simulates only about 0.35 ms per tick, so it cannot show the gain for a heavy
  simulation. That gain is not measured.

### Default: off

**Decided by the project owner on 2026-12-22: the render thread is off by default on Windows,
Linux and macOS.** In the measured scene the gain is 11 % of the frame time on frames with ticks
and 2 % over all frames, for about one refresh (3.96 ms at 239 Hz) more press-to-present delay.
A game with a heavy simulation can [opt in](#how-a-game-opts-in); that gain is not measured
yet.

### Manual checks

Two manual checks belong to the rerun:

- **Windows, Vulkan and DX12** (`ENGINE_RENDER_BACKEND=vulkan`, then `dx12`): resize, maximise,
  minimise and restore the window for a minute while it runs with `ENGINE_PIPELINED=1`. No hang,
  no `did not finish presenting a frame` error.

  **Passed on 2026-12-22**: 64 scripted resize, maximise, minimise and restore actions on each
  backend, clean exit, no errors in the log.
- **macOS** (Apple silicon, release build), needed before a game opts in there. **Not measured.**

  ```bash
  cargo build --release --manifest-path examples/programmable-world/Cargo.toml --features desktop
  ENGINE_PIPELINED=1 ENGINE_FRAME_TIMING=macos-pipelined.json \
    examples/programmable-world/target/release/programmable-world --window
  ```

  Run it for 10 minutes with live resize, full screen, minimise and moving between displays. Until
  that passes, opting in on macOS is unverified.

### Separate finding: DX12 start-up

On DX12 the window opens after about 37 s, with pipelining off and on; on Vulkan it takes 0.7 s.
Node `desktop-dx12-startup` tracks it.
