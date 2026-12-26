# Blocking file work on Bevy workers

Use `engine_cpu::io::try_submit(priority, bytes, work)` for one coarse blocking
operation. Use OS file calls directly inside the closure. Keep native async
operations on their existing executors. Poll `Job::try_take` once per tick
until it returns `Some`. Apply changes on the owner. Never enqueue from an
audio callback. Device submission and simulation remain on their owners.

Before CPU setup, the first submission creates two private Bevy I/O workers.
After setup, new tasks use the configured `IoTaskPool` and its affinity and
QoS hooks. Bootstrap workers can finish earlier work and remain idle for the
process lifetime. The process keeps using the private pool if no global I/O
pool is configured. When a host has already installed its own I/O pool,
asynchronous tasks use it. Synchronous requests use the bootstrap workers
because an unregistered host worker could otherwise wait on its own pool.
Bevy owns execution order. There is no second work queue.
A separate compute pool stays available while file operations block.

| Class | Outstanding tasks | Declared window |
| --- | --- | --- |
| Urgent (visible, forced, audio) | 32 | 128 MiB |
| Background | Worker count minus one, clamped to 1 through 32 | 128 MiB |

Separate credits keep one class from using up the other. Background admission
leaves a worker available for urgent work when possible. A single worker
finishes each operation before starting another. There is no preemption or
deadline guarantee. Keep operations finite and split larger transfers into
windows. A busy caller retries on a later tick. A request above its class limit
fails with `TooLarge`. Allocate after admission and charge the maximum byte
window, including any buffers captured on entry. Credits last through result
collection or discard. The API trusts the declared size and cannot constrain
arbitrary closure allocations. Account separately for retained data.

Drop a job to cancel. A queued closure skips its work. A running OS call
finishes and discards its result. An unwinding panic returns `Panicked`.
Operation failures stay in the caller's result. Use `run` only where waiting
is explicit, such as forced loads or the synchronous world setting. Nested
calls run inline within the parent's byte window. Never wait for a job from
a frame system or compute task in normal streaming.

World streaming keeps its one-reader default and four-reader parallel limit.
Each read reserves 16 MiB plus one overflow byte, independent of manifest
estimates. An overloaded synchronous read remains pending for normal dispatch.
An overloaded forced request returns `streaming.cell.busy`, keeps the pin and
preserves any earlier read. Neither consumes a failed-load retry.

The disk worker hands source bytes to `AsyncComputeTaskPool` without waiting.
Before setup one private compute worker decodes scenes. Explicit synchronous
callers decode on the calling thread after the disk worker returns. Full JSON
decoding and scene validation are required. Runtime preflight bounds direct
arrays to 65,536 entries and JSON structural markers (opening delimiters,
commas and colons outside strings) to 4,194,304. Authoring uses its existing
schema validation without the streaming guard.

Before each read, reserve one of four process-wide decode windows. Background
work can occupy three. Each charges twice the source window plus 65,536 inline
`SceneEntity` values and 4,194,304 `serde_json::Value` slots. This estimate
accounts for expansion separately from I/O. Nested collections, allocator
capacity and validation scratch can vary. Only the input size, structural
counts and number of active decodes are hard limits. Decoded scenes transfer
into the streamer's bounded in-flight set before ranked application so a
waiting result cannot block higher-priority admission. Explicit shutdown
invalidates pending jobs and waits up to five seconds for this world's reads.
Timeout reports `streaming.shutdown`. Other worlds keep their pool.

## CPU evidence

Pending hosted validation. Run `cargo test --locked -p engine-cpu -p engine-project-world`.
Run `cargo test --locked -p engine-project --test io_admission` for the isolated
forced and synchronous overload regression. The I/O tests use channel gates to simulate stalled operations, check CPU
progress, bootstrap and one-worker behavior, overload, delayed collection,
worker reuse, cancellation and failures.

Run `cargo run --release --locked -p engine-cpu --example opt_io_workers`.
Append `-- --full` for 60 frames of 8 MiB bulk reads instead of five frames
of 64 KiB. Each frame also reads 4 KiB of visible data. The reference submits
two independent bulk reads directly to two Bevy workers before the visible
read. Admission batches both bulk reads on one worker and reserves space for
the visible read. Both paths verify byte sums against the seeded fixture.

The JSON comparison measures total wall time and bytes processed. Each
urgent delay record gives variant, frame index and nanoseconds from request
to worker entry. Discard the first pair of runs for warmup, then compare
frame zero (first read of a fresh file) and repeat reads across five pairs.
File creation may populate the OS page cache. This does not measure physical
cold storage or guarantee disk latency. No GPU is required.
